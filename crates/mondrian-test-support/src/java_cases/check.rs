use super::model::{CaseKind, JavaCase};
use crate::CommandOutput;
use mondrian::{Member, Position, QueryResult, ScalarValue};
use std::fmt::Write;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum CaseStatus {
    /// The result equals the one Java returns.
    Passed,
    /// Java reports an error and so does the engine; the messages are not compared.
    Rejected,
    /// The engine returned something else, which is the dangerous kind of difference.
    Wrong,
    Unsupported,
    ParseError,
    /// The engine reported any other error.
    Failed,
    TimedOut,
    Crashed,
}

impl CaseStatus {
    pub const ALL: [Self; 8] = [
        Self::Passed,
        Self::Rejected,
        Self::Wrong,
        Self::Unsupported,
        Self::ParseError,
        Self::Failed,
        Self::TimedOut,
        Self::Crashed,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Rejected => "rejected",
            Self::Wrong => "wrong",
            Self::Unsupported => "unsupported",
            Self::ParseError => "parse-error",
            Self::Failed => "failed",
            Self::TimedOut => "timed-out",
            Self::Crashed => "crashed",
        }
    }

    pub fn is_success(self) -> bool {
        matches!(self, Self::Passed | Self::Rejected)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CaseOutcome {
    pub status: CaseStatus,
    pub detail: String,
}

impl CaseOutcome {
    pub fn new(status: CaseStatus, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
        }
    }
}

/// Compares the output of `mondrian --json` with the case.
pub fn check_output(case: &JavaCase, output: &CommandOutput) -> CaseOutcome {
    if output.exit_code == 0 {
        let result = match serde_json::from_slice::<QueryResult>(&output.stdout) {
            Ok(result) => result,
            Err(error) => return CaseOutcome::new(CaseStatus::Failed, error.to_string()),
        };
        if case.kind == CaseKind::Error {
            let detail = format!("expected an error: {}", first_line(&case.expected));
            return CaseOutcome::new(CaseStatus::Wrong, detail);
        }
        if case.kind == CaseKind::Number {
            return check_number(case, &result);
        }
        return match difference(&case.expected, &render_result(case.kind, &result)) {
            None => CaseOutcome::new(CaseStatus::Passed, ""),
            Some(detail) => CaseOutcome::new(CaseStatus::Wrong, detail),
        };
    }
    let message = String::from_utf8_lossy(&output.stderr);
    // The CLI prints the cause on the last lines, below a general message.
    let cause = message.rsplit("Caused by:").next().unwrap_or_default();
    let cause = cause.split_whitespace().collect::<Vec<_>>().join(" ");
    let status = if output.exit_code != 1 {
        CaseStatus::Crashed
    } else if cause.contains("unsupported operation") {
        CaseStatus::Unsupported
    } else if cause.contains("MDX parse error") {
        // A query that Java can parse was not rejected for the right reason.
        if case.kind == CaseKind::Error && is_syntax_error(&case.expected) {
            CaseStatus::Rejected
        } else {
            CaseStatus::ParseError
        }
    } else if case.kind == CaseKind::Error && !cause.contains("database error") {
        CaseStatus::Rejected
    } else {
        CaseStatus::Failed
    };
    CaseOutcome::new(status, cause)
}

fn is_syntax_error(message: &str) -> bool {
    [
        "Syntax error",
        "Lexical error",
        "Encountered",
        "parser",
        "Failed to parse",
    ]
    .iter()
    .any(|text| message.contains(text))
}

fn check_number(case: &JavaCase, result: &QueryResult) -> CaseOutcome {
    let actual = result.cells.first().map(|cell| &cell.value);
    let matches = case
        .expected
        .parse::<f64>()
        .ok()
        .zip(actual.and_then(ScalarValue::as_f64))
        .is_some_and(|(expected, actual)| {
            (expected - actual).abs() <= case.delta.unwrap_or_default()
        });
    if matches {
        return CaseOutcome::new(CaseStatus::Passed, "");
    }
    let actual = actual.map(ToString::to_string).unwrap_or_default();
    let detail = format!("expected {}, actual `{actual}`", case.expected);
    CaseOutcome::new(CaseStatus::Wrong, detail)
}

/// Prints a result the way the Java test suite does.
pub fn render_result(kind: CaseKind, result: &QueryResult) -> String {
    match kind {
        CaseKind::Value | CaseKind::Number => result
            .cells
            .first()
            .map(|cell| cell.formatted_value.clone())
            .unwrap_or_default(),
        CaseKind::Axis => {
            let positions = result.axes.first().map(|axis| axis.positions.as_slice());
            let lines = positions.unwrap_or_default().iter().map(|position| {
                match position.members.as_slice() {
                    [member] => member.unique_name.clone(),
                    _ => braced(position),
                }
            });
            lines.collect::<Vec<_>>().join("\n")
        }
        CaseKind::Query | CaseKind::Error => render_query(result),
    }
}

/// Follows Java `ResultBase.print`: the slicer, the axes and one line for every cell.
fn render_query(result: &QueryResult) -> String {
    let mut text = String::from("Axis #0:\n");
    match &result.slicer {
        Some(slicer) => slicer
            .positions
            .iter()
            .for_each(|position| push_line(&mut text, &braced(position))),
        None => push_line(&mut text, "{}"),
    }
    // A query without axes has one cell; the engine reports it on an empty axis.
    let has_axes = result
        .axes
        .iter()
        .flat_map(|axis| &axis.positions)
        .any(|position| !position.members.is_empty())
        || result.cells.is_empty();
    if !has_axes {
        text.push_str(&render_result(CaseKind::Value, result));
        return text;
    }
    for (index, axis) in result.axes.iter().enumerate() {
        push_line(&mut text, &format!("Axis #{}:", index + 1));
        for position in &axis.positions {
            push_line(&mut text, &braced(position));
        }
    }
    let columns = result.axes.first().map_or(0, |axis| axis.positions.len());
    let rows = result.axes.get(1).map_or(1, |axis| axis.positions.len());
    if columns > 0 && rows > 0 {
        for (index, cell) in result.cells.iter().enumerate() {
            let row = index / columns % rows;
            push_line(&mut text, &format!("Row #{row}: {}", cell.formatted_value));
        }
    }
    text
}

fn push_line(text: &mut String, line: &str) {
    let _ = writeln!(text, "{line}");
}

fn braced(position: &Position) -> String {
    let name = |member: &Member| member.unique_name.clone();
    let names = position.members.iter().map(name).collect::<Vec<_>>();
    format!("{{{}}}", names.join(", "))
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// Describes the first line that differs.
fn difference(expected: &str, actual: &str) -> Option<String> {
    let (expected, actual) = (expected.trim_end(), actual.trim_end());
    if expected == actual {
        return None;
    }
    let mut expected = expected.lines();
    let mut actual = actual.lines();
    let mut line = 0;
    loop {
        line += 1;
        match (expected.next(), actual.next()) {
            (None, None) => return None,
            (left, right) if left == right => {}
            (left, right) => {
                let show = |line: Option<&str>| {
                    line.map_or_else(|| "nothing".to_owned(), |line| format!("`{line}`"))
                };
                return Some(format!(
                    "line {line}: expected {}, actual {}",
                    show(left),
                    show(right)
                ));
            }
        }
    }
}
