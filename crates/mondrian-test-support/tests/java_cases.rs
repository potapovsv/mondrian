use mondrian::{Axis, AxisOrdinal, Cell, Member, Position, QueryResult, ScalarValue};
use mondrian_test_support::*;
use std::collections::BTreeMap;

const SOURCE: &str = r#"
package mondrian.test;
/* A comment with "quotes" and a brace { */
public class SampleTest extends FoodMartTestCase {
    static final String PREFIX = "[Time]";
    private static final String YEAR = PREFIX + ".[1997]";

    public void testConstants() {
        String query = "select {" + YEAR + "} on 0\n"
            + "from [Sales]"; // the end
        final String expected = "Axis #0:" + nl;
        assertQueryReturns(query, expected + fold("{}\n"));
        query = "changed";
        assertQueryReturns(query, "x");
        assertAxisReturns("{[A], [\"B\"]}", "[A]");
    }

    public void testExpressions() {
        assertExprReturns("'a' + 1", null);
        assertBooleanExprReturns("1 < 2", true);
        assertExprReturns("Pi()", -3.14, 0.01d);
        getTestContext().withCube("Sales Ragged").assertExprThrows("1 / x", "x");
    }

    public void testRequirements() {
        if (MondrianProperties.instance().SsasCompatibleNaming.get()) {
            assertAxisReturns("a", "b");
        }
        assertAxisReturns("plain", "b");
        propSaver.set(propSaver.properties.MaxConstraints, 1);
        assertAxisReturns("changed", "b");
        propSaver.reset();
        assertAxisReturns("restored", "b");
    }

    public void testSkipped() {
        final TestContext context = getTestContext().withSchema("<Schema/>");
        context.assertQueryReturns("q", "r");
        TestContext.instance().create(null, null).assertQueryReturns("q", "r");
        assertQueryReturns(build("q"), "r");
        String text = "a";
        for (int i = 0; i < 2; i++) {
            text += "b";
        }
        assertQueryReturns(text, "r");
        TestContext ragged = getTestContext().withCube("[Sales Ragged]");
        ragged.assertAxisReturns("last", "r");
    }
}
"#;

fn sample() -> Extraction {
    extract_source("mondrian/test/SampleTest.java", SOURCE)
}

fn case(name: &str) -> JavaCase {
    let files = sample().files;
    let mut cases = files.into_iter().flat_map(|file| file.cases);
    cases.find(|case| case.name == name).expect(name)
}

#[test]
fn strings_are_joined_from_literals_constants_and_locals() {
    let first = case("testConstants#1");
    assert_eq!(first.kind, CaseKind::Query);
    assert_eq!(first.line, 12);
    assert_eq!(first.mdx, "select {[Time].[1997]} on 0\nfrom [Sales]");
    assert_eq!(first.expected, "Axis #0:\n{}\n");
    assert_eq!(case("testConstants#2").mdx, "changed");
    let axis = case("testConstants#3");
    assert_eq!(axis.mdx, "select {{[A], [\"B\"]}} on columns from Sales");
}

#[test]
fn expressions_become_the_queries_that_java_runs() {
    let text = case("testExpressions#1");
    assert_eq!(
        text.mdx,
        "with member [Measures].[Foo] as '''a'' + 1' \
         select {[Measures].[Foo]} on columns from Sales"
    );
    assert_eq!(text.expected, "");
    let boolean = case("testExpressions#2");
    assert!(boolean.mdx.contains("Iif (1 < 2,\"true\",\"false\")"));
    assert_eq!(boolean.expected, "true");
    let number = case("testExpressions#3");
    assert_eq!((number.kind, number.delta), (CaseKind::Number, Some(0.01)));
    assert_eq!(number.expected, "-3.14");
    let error = case("testExpressions#4");
    assert_eq!(error.kind, CaseKind::Error);
    assert!(error.mdx.ends_with("from [Sales Ragged]"));
}

#[test]
fn assertions_that_need_other_settings_are_marked() {
    let requires = |index: usize| case(&format!("testRequirements#{index}")).requires;
    assert_eq!(requires(1), Some(Requirement::Branch));
    assert_eq!(requires(2), None);
    assert_eq!(requires(3), Some(Requirement::Properties));
    assert_eq!(requires(4), None);
}

#[test]
fn assertions_without_constants_or_with_another_schema_are_counted() {
    let skipped = sample().skipped;
    assert_eq!(skipped[&SkipReason::CustomContext], 2);
    assert_eq!(skipped[&SkipReason::ComputedArgument], 2);
    let last = case("testSkipped#5");
    assert_eq!(last.mdx, "select {last} on columns from [Sales Ragged]");
}

#[test]
fn case_files_match_the_java_sources() {
    let extracted = extract_directory(&java_test_source_directory()).unwrap();
    let mut extracted = extracted.files;
    let mut stored = load_java_cases(&java_case_directory()).unwrap();
    extracted.sort_by(|left, right| left.source.cmp(&right.source));
    stored.sort_by(|left, right| left.source.cmp(&right.source));
    assert!(
        extracted == stored,
        "the case files are out of date: run mondrian-extract-java-cases"
    );
    let count = stored.iter().map(|file| file.cases.len()).sum::<usize>();
    assert!(count > 1400, "only {count} cases");
}

fn result() -> QueryResult {
    let position = |names: &[&str]| Position {
        members: names
            .iter()
            .map(|name| Member {
                unique_name: (*name).into(),
                caption: (*name).into(),
                dimension: String::new(),
                hierarchy: String::new(),
                level: String::new(),
            })
            .collect(),
    };
    let cell = |ordinal: usize, text: &str| Cell {
        ordinal,
        value: ScalarValue::Integer(ordinal as i64),
        formatted_value: text.into(),
        properties: BTreeMap::new(),
    };
    QueryResult {
        axes: vec![
            Axis {
                ordinal: AxisOrdinal::from_number(0),
                positions: vec![position(&["[A]"]), position(&["[B]"])],
            },
            Axis {
                ordinal: AxisOrdinal::from_number(1),
                positions: vec![position(&["[X]", "[Y]"])],
            },
        ],
        slicer: None,
        cells: vec![cell(0, "1"), cell(1, "")],
    }
}

#[test]
fn results_are_printed_like_java_prints_them() {
    let result = result();
    assert_eq!(
        render_result(CaseKind::Query, &result),
        "Axis #0:\n{}\nAxis #1:\n{[A]}\n{[B]}\nAxis #2:\n{[X], [Y]}\nRow #0: 1\nRow #0: \n"
    );
    assert_eq!(render_result(CaseKind::Axis, &result), "[A]\n[B]");
    assert_eq!(render_result(CaseKind::Value, &result), "1");
}

#[test]
fn outcomes_tell_wrong_results_from_missing_features() {
    let case = |kind, expected: &str| JavaCase {
        name: "test#1".into(),
        line: 1,
        kind,
        requires: None,
        mdx: String::new(),
        expected: expected.into(),
        delta: Some(0.5),
    };
    let json = serde_json::to_string(&result()).unwrap();
    let returned = CommandOutput::text(0, json, "");
    let status = |case: &JavaCase, output: &CommandOutput| check_output(case, output).status;
    assert_eq!(
        status(&case(CaseKind::Axis, "[A]\n[B]"), &returned),
        CaseStatus::Passed
    );
    assert_eq!(
        status(&case(CaseKind::Number, "0.4"), &returned),
        CaseStatus::Passed
    );
    assert_eq!(
        status(&case(CaseKind::Number, "0.6"), &returned),
        CaseStatus::Wrong
    );
    assert_eq!(
        status(&case(CaseKind::Error, "message"), &returned),
        CaseStatus::Wrong
    );
    let wrong = check_output(&case(CaseKind::Axis, "[A]\n[C]"), &returned);
    assert_eq!(wrong.detail, "line 2: expected `[C]`, actual `[B]`");

    let failed = |exit_code, cause: &str| {
        CommandOutput::text(
            exit_code,
            "",
            format!("Error: failed\n\nCaused by:\n    {cause}\n"),
        )
    };
    let value = case(CaseKind::Value, "1");
    let error = case(CaseKind::Error, "No function matches signature");
    let syntax = case(CaseKind::Error, "Syntax error at line 1");
    for (case, output, expected) in [
        (
            &value,
            failed(1, "unsupported operation: x"),
            CaseStatus::Unsupported,
        ),
        (
            &value,
            failed(1, "MDX parse error at 1:1: x"),
            CaseStatus::ParseError,
        ),
        (
            &value,
            failed(1, "MDX validation error: x"),
            CaseStatus::Failed,
        ),
        (&value, failed(101, "x"), CaseStatus::Crashed),
        (
            &error,
            failed(1, "MDX validation error: x"),
            CaseStatus::Rejected,
        ),
        (
            &error,
            failed(1, "MDX parse error at 1:1: x"),
            CaseStatus::ParseError,
        ),
        (
            &error,
            failed(1, "unsupported operation: x"),
            CaseStatus::Unsupported,
        ),
        (&error, failed(1, "database error: x"), CaseStatus::Failed),
        (
            &syntax,
            failed(1, "MDX parse error at 1:1: x"),
            CaseStatus::Rejected,
        ),
    ] {
        assert_eq!(status(case, &output), expected);
    }
}
