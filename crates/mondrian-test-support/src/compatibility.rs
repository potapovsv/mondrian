use crate::{ComparisonOptions, QueryFixture, compare_result_with_options};
use mondrian::QueryResult;
use serde::Serialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use thiserror::Error;

#[derive(Clone)]
pub struct CommandRequest {
    pub program: PathBuf,
    pub arguments: Vec<OsString>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl CommandOutput {
    pub fn text(exit_code: i32, stdout: impl Into<String>, stderr: impl Into<String>) -> Self {
        Self {
            exit_code,
            stdout: stdout.into().into_bytes(),
            stderr: stderr.into().into_bytes(),
        }
    }
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("{message}")]
pub struct CommandRunnerError {
    pub message: String,
}

impl CommandRunnerError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

pub trait CommandRunner {
    fn run(&mut self, request: &CommandRequest) -> Result<CommandOutput, CommandRunnerError>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessCommandRunner;

impl CommandRunner for ProcessCommandRunner {
    fn run(&mut self, request: &CommandRequest) -> Result<CommandOutput, CommandRunnerError> {
        let output = Command::new(&request.program)
            .args(&request.arguments)
            .output()
            .map_err(|error| {
                CommandRunnerError::new(format!(
                    "cannot start {}: {error}",
                    request.program.display()
                ))
            })?;
        Ok(CommandOutput {
            exit_code: output.status.code().unwrap_or(-1),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

pub struct CompatibilityConfig {
    pub database_url: String,
    pub catalog: PathBuf,
    pub mondrian_binary: PathBuf,
    pub filter: Option<String>,
    pub fail_fast: bool,
    pub comparison_options: ComparisonOptions,
}

impl CompatibilityConfig {
    pub fn new(
        database_url: impl Into<String>,
        catalog: impl Into<PathBuf>,
        mondrian_binary: impl Into<PathBuf>,
    ) -> Self {
        Self {
            database_url: database_url.into(),
            catalog: catalog.into(),
            mondrian_binary: mondrian_binary.into(),
            filter: None,
            fail_fast: false,
            comparison_options: ComparisonOptions::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FixtureCompatibilityStatus {
    Parse,
    Execution,
    Comparison,
    Success,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct FixtureCompatibilityResult {
    pub fixture: String,
    pub status: FixtureCompatibilityStatus,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct CompatibilityReport {
    pub total_fixtures: usize,
    pub selected_fixtures: usize,
    pub executed: usize,
    pub filtered: usize,
    pub success: usize,
    pub parse_errors: usize,
    pub execution_errors: usize,
    pub comparison_errors: usize,
    pub stopped_early: bool,
    pub results: Vec<FixtureCompatibilityResult>,
}

impl CompatibilityReport {
    pub fn failure_count(&self) -> usize {
        self.parse_errors + self.execution_errors + self.comparison_errors
    }

    pub fn has_failures(&self) -> bool {
        self.failure_count() > 0
    }
}

pub fn default_mondrian_binary() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug")
        .join(format!("mondrian{}", std::env::consts::EXE_SUFFIX))
}

pub fn run_fixture_compatibility<R: CommandRunner + ?Sized>(
    fixtures: &[QueryFixture],
    config: &CompatibilityConfig,
    runner: &mut R,
) -> CompatibilityReport {
    let selected_fixtures = fixtures
        .iter()
        .filter(|fixture| fixture_matches(fixture, config.filter.as_deref()))
        .count();
    let mut report = CompatibilityReport {
        total_fixtures: fixtures.len(),
        selected_fixtures,
        filtered: fixtures.len() - selected_fixtures,
        ..CompatibilityReport::default()
    };

    for fixture in fixtures {
        if !fixture_matches(fixture, config.filter.as_deref()) {
            continue;
        }
        let label = fixture_label(fixture);
        let request = command_request(config, fixture);
        let (status, detail) = match runner.run(&request) {
            Err(error) => (
                FixtureCompatibilityStatus::Execution,
                Some(format!(
                    "{label}: {}",
                    sanitize_diagnostic(&error.to_string(), &config.database_url)
                )),
            ),
            Ok(output) if output.exit_code != 0 => {
                let diagnostic = if output.stderr.is_empty() {
                    sanitize_diagnostic(
                        &String::from_utf8_lossy(&output.stdout),
                        &config.database_url,
                    )
                } else {
                    sanitize_diagnostic(
                        &String::from_utf8_lossy(&output.stderr),
                        &config.database_url,
                    )
                };
                let status = if is_parse_diagnostic(&diagnostic) {
                    FixtureCompatibilityStatus::Parse
                } else {
                    FixtureCompatibilityStatus::Execution
                };
                (
                    status,
                    Some(format!(
                        "{label}: Mondrian CLI exited with code {}: {}",
                        output.exit_code,
                        nonempty_diagnostic(diagnostic)
                    )),
                )
            }
            Ok(output) => match serde_json::from_slice::<QueryResult>(&output.stdout) {
                Err(error) => (
                    FixtureCompatibilityStatus::Execution,
                    Some(format!("{label}: invalid QueryResult JSON: {error}")),
                ),
                Ok(actual) => match compare_result_with_options(
                    &fixture.expected_result,
                    &actual,
                    &config.comparison_options,
                ) {
                    Ok(()) => (FixtureCompatibilityStatus::Success, None),
                    Err(error) => (
                        FixtureCompatibilityStatus::Comparison,
                        Some(format!("{label}: {error}")),
                    ),
                },
            },
        };

        report.executed += 1;
        match status {
            FixtureCompatibilityStatus::Parse => report.parse_errors += 1,
            FixtureCompatibilityStatus::Execution => report.execution_errors += 1,
            FixtureCompatibilityStatus::Comparison => report.comparison_errors += 1,
            FixtureCompatibilityStatus::Success => report.success += 1,
        }
        let failed = status != FixtureCompatibilityStatus::Success;
        let detail = detail.map(|detail| sanitize_diagnostic(&detail, &config.database_url));
        report.results.push(FixtureCompatibilityResult {
            fixture: label,
            status,
            detail,
        });
        if failed && config.fail_fast {
            report.stopped_early = report.executed < report.selected_fixtures;
            break;
        }
    }
    report
}

fn command_request(config: &CompatibilityConfig, fixture: &QueryFixture) -> CommandRequest {
    CommandRequest {
        program: config.mondrian_binary.clone(),
        arguments: vec![
            OsString::from("--database-url"),
            OsString::from(&config.database_url),
            OsString::from("--catalog"),
            config.catalog.as_os_str().to_owned(),
            OsString::from("--mdx"),
            OsString::from(&fixture.mdx_query),
            OsString::from("--json"),
        ],
    }
}

fn fixture_matches(fixture: &QueryFixture, filter: Option<&str>) -> bool {
    filter.is_none_or(|filter| {
        fixture
            .path
            .as_ref()
            .is_some_and(|path| path.to_string_lossy().contains(filter))
    })
}

fn fixture_label(fixture: &QueryFixture) -> String {
    fixture.path.as_ref().map_or_else(
        || "<inline fixture>".to_owned(),
        |path| path.display().to_string(),
    )
}

fn is_parse_diagnostic(diagnostic: &str) -> bool {
    let diagnostic = diagnostic.to_ascii_lowercase();
    diagnostic.contains("mdx parse error") || diagnostic.contains("mdx validation error")
}

fn nonempty_diagnostic(diagnostic: String) -> String {
    if diagnostic.trim().is_empty() {
        "no diagnostic output".to_owned()
    } else {
        diagnostic
    }
}

fn sanitize_diagnostic(diagnostic: &str, database_url: &str) -> String {
    let mut sanitized = diagnostic.to_owned();
    redact(&mut sanitized, database_url, "<redacted-database-url>");
    if let Some(scheme) = database_url.find("://") {
        let authority_start = scheme + 3;
        let authority_end = database_url[authority_start..]
            .find('/')
            .map_or(database_url.len(), |offset| authority_start + offset);
        let authority = &database_url[authority_start..authority_end];
        if let Some(at) = authority.rfind('@') {
            let credentials = &authority[..at];
            redact(&mut sanitized, credentials, "<redacted-credentials>");
            if let Some(colon) = credentials.find(':') {
                redact(&mut sanitized, &credentials[..colon], "<redacted-username>");
                redact(
                    &mut sanitized,
                    &credentials[colon + 1..],
                    "<redacted-password>",
                );
            } else {
                redact(&mut sanitized, credentials, "<redacted-username>");
            }
        }
    }
    const MAX_DIAGNOSTIC_CHARS: usize = 8_000;
    if sanitized.chars().count() > MAX_DIAGNOSTIC_CHARS {
        sanitized = sanitized.chars().take(MAX_DIAGNOSTIC_CHARS).collect();
        sanitized.push_str("...");
    }
    sanitized
}

fn redact(text: &mut String, secret: &str, replacement: &str) {
    if !secret.is_empty() {
        *text = text.replace(secret, replacement);
    }
}
