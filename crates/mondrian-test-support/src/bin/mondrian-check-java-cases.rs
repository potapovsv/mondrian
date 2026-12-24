use clap::Parser;
use mondrian_test_support::{
    CaseOutcome, CaseStatus, CommandOutput, JavaCase, check_output, default_mondrian_binary,
    java_case_directory, load_java_cases,
};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[derive(Parser)]
#[command(about = "Compare the engine with the results expected by the Java test suite")]
struct Arguments {
    #[arg(long, value_name = "DATABASE_URL")]
    database_url: String,
    #[arg(long, default_value = "demo/FoodMart.xml")]
    catalog: PathBuf,
    #[arg(long, value_name = "PATH")]
    mondrian_bin: Option<PathBuf>,
    #[arg(long, value_name = "DIRECTORY", default_value_os_t = java_case_directory())]
    cases: PathBuf,
    /// Only cases whose name, such as `FunctionTest.testDivide#2`, contains this text.
    #[arg(long, default_value = "")]
    filter: String,
    /// Also run cases that depend on Mondrian properties or on a branch in the test.
    #[arg(long)]
    all: bool,
    #[arg(long, default_value_t = 8)]
    jobs: usize,
    #[arg(long, value_name = "SECONDS", default_value_t = 60)]
    timeout: u64,
    /// Write one line for every case: name, status and detail, separated by tabs.
    #[arg(long, value_name = "FILE")]
    report: Option<PathBuf>,
    /// Compare with an earlier report; the exit code is 1 when a case got worse.
    #[arg(long, value_name = "FILE")]
    compare: Option<PathBuf>,
}

fn main() -> ExitCode {
    match run(&Arguments::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}

fn run(arguments: &Arguments) -> Result<bool, Box<dyn std::error::Error>> {
    let binary = arguments
        .mondrian_bin
        .clone()
        .unwrap_or_else(default_mondrian_binary);
    if !binary.is_file() {
        return Err(format!("Mondrian CLI binary does not exist: {}", binary.display()).into());
    }
    let mut cases = Vec::new();
    for file in load_java_cases(&arguments.cases)? {
        let class = file.class_name().to_owned();
        for case in file.cases {
            let name = format!("{class}.{}", case.name);
            if name.contains(&arguments.filter) && (arguments.all || case.requires.is_none()) {
                cases.push((name, case));
            }
        }
    }
    let outcomes = run_cases(arguments, &binary, &cases);
    print_summary(&cases, &outcomes);
    if let Some(path) = &arguments.report {
        let mut text = String::new();
        for ((name, _), outcome) in cases.iter().zip(&outcomes) {
            let detail = outcome.detail.replace(['\t', '\n'], " ");
            writeln!(text, "{name}\t{}\t{detail}", outcome.status.name())?;
        }
        std::fs::write(path, text)?;
    }
    match &arguments.compare {
        Some(path) => Ok(compare(&std::fs::read_to_string(path)?, &cases, &outcomes)),
        None => Ok(true),
    }
}

fn run_cases(
    arguments: &Arguments,
    binary: &Path,
    cases: &[(String, JavaCase)],
) -> Vec<CaseOutcome> {
    let next = AtomicUsize::new(0);
    let outcomes = Mutex::new(vec![None; cases.len()]);
    std::thread::scope(|scope| {
        for _ in 0..arguments.jobs.clamp(1, 64) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some((_, case)) = cases.get(index) else {
                        break;
                    };
                    let outcome = run_case(arguments, binary, case);
                    outcomes.lock().unwrap_or_else(|error| error.into_inner())[index] =
                        Some(outcome);
                }
            });
        }
    });
    let outcomes = outcomes
        .into_inner()
        .unwrap_or_else(|error| error.into_inner());
    outcomes
        .into_iter()
        .map(|outcome| outcome.unwrap_or_else(|| CaseOutcome::new(CaseStatus::Failed, "not run")))
        .collect()
}

fn run_case(arguments: &Arguments, binary: &Path, case: &JavaCase) -> CaseOutcome {
    let mut command = Command::new(binary);
    command
        .arg("--database-url")
        .arg(&arguments.database_url)
        .arg("--catalog")
        .arg(&arguments.catalog)
        // One argument, because a query may start with a comment: --mdx=-- text
        .arg(format!("--mdx={}", case.mdx))
        .arg("--json");
    let mut outcome = match execute(command, Duration::from_secs(arguments.timeout)) {
        Ok(Some(output)) => check_output(case, &output),
        Ok(None) => CaseOutcome::new(CaseStatus::TimedOut, ""),
        Err(error) => CaseOutcome::new(CaseStatus::Failed, error.to_string()),
    };
    outcome.detail = outcome
        .detail
        .replace(&arguments.database_url, "<database-url>");
    outcome
}

/// Runs a command and returns `None` when it takes too long.
fn execute(mut command: Command, timeout: Duration) -> std::io::Result<Option<CommandOutput>> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Both pipes are read while the child runs, or a large result would block it.
    let stdout = child.stdout.take().map(read_in_background);
    let stderr = child.stderr.take().map(read_in_background);
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            break None;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let collect = |reader: Option<std::thread::JoinHandle<Vec<u8>>>| {
        reader
            .and_then(|reader| reader.join().ok())
            .unwrap_or_default()
    };
    let (stdout, stderr) = (collect(stdout), collect(stderr));
    Ok(status.map(|status| CommandOutput {
        exit_code: status.code().unwrap_or(-1),
        stdout,
        stderr,
    }))
}

fn read_in_background(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        bytes
    })
}

fn print_summary(cases: &[(String, JavaCase)], outcomes: &[CaseOutcome]) {
    let mut classes: BTreeMap<&str, HashMap<CaseStatus, usize>> = BTreeMap::new();
    for ((name, _), outcome) in cases.iter().zip(outcomes) {
        let class = name.split('.').next().unwrap_or(name);
        *classes
            .entry(class)
            .or_default()
            .entry(outcome.status)
            .or_default() += 1;
    }
    let count = |statuses: &HashMap<CaseStatus, usize>, status| {
        statuses.get(&status).copied().unwrap_or_default()
    };
    println!("{:<44}{:>7}  not successful", "class", "good");
    for (class, statuses) in &classes {
        let total = statuses.values().sum::<usize>();
        let good = CaseStatus::ALL
            .into_iter()
            .filter(|status| status.is_success());
        let good = good.map(|status| count(statuses, status)).sum::<usize>();
        let rest = CaseStatus::ALL
            .into_iter()
            .filter(|status| !status.is_success() && count(statuses, *status) > 0)
            .map(|status| format!("{} {}", status.name(), count(statuses, status)))
            .collect::<Vec<_>>();
        println!(
            "{class:<44}{:>7}  {}",
            format!("{good}/{total}"),
            rest.join(", ")
        );
    }
    println!();
    for status in CaseStatus::ALL {
        let total = outcomes.iter().filter(|outcome| outcome.status == status);
        println!("{:<12}{:>5}", status.name(), total.count());
    }
    println!("{:<12}{:>5}", "total", outcomes.len());
}

/// Prints the changes since an earlier report; returns whether nothing got worse.
fn compare(report: &str, cases: &[(String, JavaCase)], outcomes: &[CaseOutcome]) -> bool {
    let earlier = report
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            Some((fields.next()?, fields.next()?))
        })
        .collect::<HashMap<_, _>>();
    let is_success = |name: &str| {
        CaseStatus::ALL
            .into_iter()
            .any(|status| status.is_success() && status.name() == name)
    };
    let (mut fixed, mut worse) = (0, Vec::new());
    for ((name, _), outcome) in cases.iter().zip(outcomes) {
        match earlier.get(name.as_str()).map(|status| is_success(status)) {
            Some(false) if outcome.status.is_success() => fixed += 1,
            Some(true) if !outcome.status.is_success() => worse.push((name, outcome)),
            _ => {}
        }
    }
    println!("\nfixed {fixed}, worse {}", worse.len());
    for (name, outcome) in &worse {
        println!("  {name}: {} {}", outcome.status.name(), outcome.detail);
    }
    worse.is_empty()
}
