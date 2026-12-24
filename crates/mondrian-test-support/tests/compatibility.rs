use mondrian::{Axis, AxisOrdinal, Cell, Member, Position, QueryResult, ScalarValue};
use mondrian_test_support::{
    CanonicalValue, CommandOutput, CommandRequest, CommandRunner, CommandRunnerError,
    CompatibilityConfig, ExpectedAxis, ExpectedCell, ExpectedResult, ExpectedRow, ExpectedTuple,
    FixtureCompatibilityStatus, QueryFixture, run_fixture_compatibility,
};
use rust_decimal::Decimal;
use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Default)]
struct MockCommandRunner {
    responses: VecDeque<Result<CommandOutput, CommandRunnerError>>,
    requests: Vec<CommandRequest>,
}

impl MockCommandRunner {
    fn with_responses(
        responses: impl IntoIterator<Item = Result<CommandOutput, CommandRunnerError>>,
    ) -> Self {
        Self {
            responses: responses.into_iter().collect(),
            requests: Vec::new(),
        }
    }
}

impl CommandRunner for MockCommandRunner {
    fn run(&mut self, request: &CommandRequest) -> Result<CommandOutput, CommandRunnerError> {
        self.requests.push(request.clone());
        self.responses
            .pop_front()
            .expect("unexpected Mondrian CLI invocation")
    }
}

#[test]
fn success_uses_the_external_cli_contract() {
    let fixture = fixture("queryTest_success.xml");
    let mut runner = MockCommandRunner::with_responses([Ok(success_output())]);
    let config = config();

    let report = run_fixture_compatibility(&[fixture], &config, &mut runner);

    assert_eq!(report.success, 1);
    assert_eq!(report.executed, 1);
    assert!(!report.has_failures());
    assert_eq!(runner.requests.len(), 1);
    let request = &runner.requests[0];
    assert_eq!(
        request.program,
        PathBuf::from("target/debug/mondrian-double")
    );
    assert!(
        request
            .arguments
            .contains(&OsString::from("--database-url"))
    );
    assert!(request.arguments.contains(&OsString::from("--catalog")));
    assert!(request.arguments.contains(&OsString::from("--mdx")));
    assert!(request.arguments.contains(&OsString::from("select 1")));
    assert_eq!(request.arguments.last(), Some(&OsString::from("--json")));
}

#[test]
fn classifies_parse_and_execution_nonzero_exits() {
    let fixtures = [
        fixture("queryTest_parse.xml"),
        fixture("queryTest_execute.xml"),
    ];
    let mut runner = MockCommandRunner::with_responses([
        Ok(CommandOutput::text(
            1,
            "",
            "Error: MDX execution failed\nCaused by: MDX parse error at 1:2: bad token",
        )),
        Ok(CommandOutput::text(2, "", "database connection failed")),
    ]);

    let report = run_fixture_compatibility(&fixtures, &config(), &mut runner);

    assert_eq!(report.parse_errors, 1);
    assert_eq!(report.execution_errors, 1);
    assert_eq!(report.results[0].status, FixtureCompatibilityStatus::Parse);
    assert_eq!(
        report.results[1].status,
        FixtureCompatibilityStatus::Execution
    );
    assert!(
        report.results[0]
            .detail
            .as_ref()
            .unwrap()
            .contains("queryTest_parse.xml")
    );
}

#[test]
fn malformed_json_is_an_execution_failure() {
    let mut runner =
        MockCommandRunner::with_responses([Ok(CommandOutput::text(0, "this is not JSON", ""))]);

    let report =
        run_fixture_compatibility(&[fixture("queryTest_json.xml")], &config(), &mut runner);

    assert_eq!(report.execution_errors, 1);
    let detail = report.results[0].detail.as_ref().unwrap();
    assert!(detail.contains("queryTest_json.xml"));
    assert!(detail.contains("invalid QueryResult JSON"));
}

#[test]
fn comparison_mismatch_contains_fixture_and_cell_path() {
    let mut result = actual_result(1);
    result.cells[0].value = ScalarValue::Integer(2);
    let output = CommandOutput {
        exit_code: 0,
        stdout: serde_json::to_vec(&result).unwrap(),
        stderr: Vec::new(),
    };
    let mut runner = MockCommandRunner::with_responses([Ok(output)]);

    let report =
        run_fixture_compatibility(&[fixture("queryTest_mismatch.xml")], &config(), &mut runner);

    assert_eq!(report.comparison_errors, 1);
    let detail = report.results[0].detail.as_ref().unwrap();
    assert!(detail.contains("queryTest_mismatch.xml"));
    assert!(detail.contains("cells[0]"));
    assert!(detail.contains("expected 1 ± 0.001"));
    assert!(detail.contains("actual 2"));
}

#[test]
fn member_unique_name_aliases_are_explicitly_opt_in() {
    let mut fixture = member_fixture();
    let actual = member_result();
    let output = CommandOutput {
        exit_code: 0,
        stdout: serde_json::to_vec(&actual).unwrap(),
        stderr: Vec::new(),
    };
    let mut strict_runner = MockCommandRunner::with_responses([Ok(output.clone())]);
    let strict = run_fixture_compatibility(
        std::slice::from_ref(&fixture),
        &config(),
        &mut strict_runner,
    );
    assert_eq!(strict.comparison_errors, 1);

    let mut config = config();
    config.comparison_options.member_unique_name_aliases.insert(
        "[Measures].[Unit Sales]".to_owned(),
        "Measures.[Unit Sales]".to_owned(),
    );
    fixture.path = Some(PathBuf::from("queryTest_alias.xml"));
    let mut alias_runner = MockCommandRunner::with_responses([Ok(output)]);
    let aliased = run_fixture_compatibility(&[fixture], &config, &mut alias_runner);
    assert_eq!(aliased.success, 1);
    assert!(!aliased.has_failures());
}

#[test]
fn filter_fail_fast_and_json_report_are_consistent() {
    let fixtures = [
        fixture("queryTest_a.xml"),
        fixture("other_b.xml"),
        fixture("queryTest_c.xml"),
    ];
    let mut runner =
        MockCommandRunner::with_responses([Ok(success_output()), Ok(success_output())]);
    let mut filter_config = config();
    filter_config.filter = Some("queryTest".to_owned());

    let report = run_fixture_compatibility(&fixtures, &filter_config, &mut runner);

    assert_eq!(report.total_fixtures, 3);
    assert_eq!(report.selected_fixtures, 2);
    assert_eq!(report.filtered, 1);
    assert_eq!(report.executed, 2);
    assert_eq!(report.success, 2);
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["selected_fixtures"], 2);
    assert_eq!(json["filtered"], 1);
    assert_eq!(json["results"][0]["status"], "success");

    let fixtures = [
        fixture("queryTest_a.xml"),
        fixture("queryTest_b.xml"),
        fixture("queryTest_c.xml"),
    ];
    let mut runner = MockCommandRunner::with_responses([
        Ok(CommandOutput::text(1, "", "execution failed")),
        Ok(success_output()),
    ]);
    let mut config = config();
    config.fail_fast = true;
    let report = run_fixture_compatibility(&fixtures, &config, &mut runner);
    assert_eq!(report.executed, 1);
    assert!(report.stopped_early);
    assert_eq!(runner.requests.len(), 1);
    assert_eq!(runner.responses.len(), 1);
}

#[test]
fn diagnostics_and_json_report_redact_database_credentials() {
    let url = "mysql://admin:supersecret@localhost/foodmart";
    let fixtures = [
        fixture("queryTest_url.xml"),
        fixture("queryTest_password.xml"),
    ];
    let mut runner = MockCommandRunner::with_responses([
        Ok(CommandOutput::text(
            1,
            "",
            format!("cannot connect to {url}"),
        )),
        Err(CommandRunnerError::new(
            "authentication failed for admin:supersecret; user admin; password supersecret",
        )),
    ]);
    let mut config = config();
    config.database_url = url.to_owned();

    let report = run_fixture_compatibility(&fixtures, &config, &mut runner);
    let json = serde_json::to_string(&report).unwrap();

    assert!(!json.contains(url));
    assert!(!json.contains("admin:supersecret"));
    assert!(!json.contains("supersecret"));
    assert!(!json.contains("user admin"));
    assert!(json.contains("redacted"));
}

fn config() -> CompatibilityConfig {
    CompatibilityConfig::new(
        "mysql://admin:supersecret@localhost/foodmart",
        "demo/FoodMart.xml",
        "target/debug/mondrian-double",
    )
}

fn fixture(path: &str) -> QueryFixture {
    QueryFixture {
        path: Some(PathBuf::from(path)),
        mdx_query: "select 1".to_owned(),
        expected_result: ExpectedResult {
            slicer: None,
            columns: None,
            rows: None,
            data: vec![ExpectedRow {
                cells: vec![ExpectedCell {
                    value: CanonicalValue::Number(Decimal::ONE),
                    formatted_value: "1".to_owned(),
                }],
            }],
        },
    }
}

fn success_output() -> CommandOutput {
    CommandOutput {
        exit_code: 0,
        stdout: serde_json::to_vec(&actual_result(1)).unwrap(),
        stderr: Vec::new(),
    }
}

fn actual_result(value: i64) -> QueryResult {
    QueryResult {
        axes: Vec::new(),
        slicer: None,
        cells: vec![Cell {
            ordinal: 0,
            value: ScalarValue::Integer(value),
            formatted_value: value.to_string(),
            properties: BTreeMap::new(),
        }],
    }
}

fn member_fixture() -> QueryFixture {
    let mut fixture = fixture("queryTest_member.xml");
    fixture.expected_result.columns = Some(ExpectedAxis {
        dimensions: vec!["[Measures]".to_owned()],
        tuples: vec![ExpectedTuple {
            members: vec!["[Measures].[Unit Sales]".to_owned()],
        }],
    });
    fixture
}

fn member_result() -> QueryResult {
    QueryResult {
        axes: vec![Axis {
            ordinal: AxisOrdinal::Columns,
            positions: vec![Position {
                members: vec![Member {
                    unique_name: "Measures.[Unit Sales]".to_owned(),
                    caption: "Unit Sales".to_owned(),
                    dimension: "[Measures]".to_owned(),
                    hierarchy: "[Measures]".to_owned(),
                    level: "Measures".to_owned(),
                }],
            }],
        }],
        ..actual_result(1)
    }
}
