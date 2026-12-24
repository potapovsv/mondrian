use clap::Parser;
use mondrian_test_support::{
    CompatibilityConfig, FixtureCompatibilityStatus, ProcessCommandRunner, default_mondrian_binary,
    load_query_fixtures, run_fixture_compatibility,
};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(about = "Run Mondrian query-file compatibility fixtures through an external CLI")]
struct Arguments {
    #[arg(long, value_name = "DATABASE_URL")]
    database_url: String,
    #[arg(long, default_value = "demo/FoodMart.xml")]
    catalog: PathBuf,
    #[arg(long, value_name = "PATH")]
    mondrian_bin: Option<PathBuf>,
    #[arg(long)]
    filter: Option<String>,
    #[arg(long)]
    fail_fast: bool,
    #[arg(long)]
    json_report: bool,
}

fn main() -> ExitCode {
    let arguments = Arguments::parse();
    let mondrian_binary = arguments
        .mondrian_bin
        .unwrap_or_else(default_mondrian_binary);
    if !mondrian_binary.is_file() {
        eprintln!(
            "Mondrian CLI binary does not exist: {}",
            mondrian_binary.display()
        );
        return ExitCode::from(2);
    }
    let fixtures = match load_query_fixtures() {
        Ok(fixtures) => fixtures,
        Err(error) => {
            eprintln!("Cannot load query fixtures: {error}");
            return ExitCode::from(2);
        }
    };
    let mut config = CompatibilityConfig::new(
        &arguments.database_url,
        &arguments.catalog,
        &mondrian_binary,
    );
    config.filter = arguments.filter;
    config.fail_fast = arguments.fail_fast;
    let mut command_runner = ProcessCommandRunner;
    let report = run_fixture_compatibility(&fixtures, &config, &mut command_runner);

    if arguments.json_report {
        match serde_json::to_string_pretty(&report) {
            Ok(json) => println!("{json}"),
            Err(error) => {
                eprintln!("Cannot serialize fixture report: {error}");
                return ExitCode::from(2);
            }
        }
    } else {
        for result in &report.results {
            let status = match result.status {
                FixtureCompatibilityStatus::Parse => "parse",
                FixtureCompatibilityStatus::Execution => "execution",
                FixtureCompatibilityStatus::Comparison => "comparison",
                FixtureCompatibilityStatus::Success => "success",
            };
            if let Some(detail) = &result.detail {
                println!("[{status}] {detail}");
            } else {
                println!("[{status}] {}", result.fixture);
            }
        }
        println!(
            "Fixtures: {} selected, {} executed, {} filtered; {} success, {} parse, {} execution, {} comparison failures",
            report.selected_fixtures,
            report.executed,
            report.filtered,
            report.success,
            report.parse_errors,
            report.execution_errors,
            report.comparison_errors
        );
    }

    if report.has_failures() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
