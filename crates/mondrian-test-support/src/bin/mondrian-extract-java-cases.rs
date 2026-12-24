use clap::Parser;
use mondrian_test_support::{
    extract_directory, java_case_directory, java_test_source_directory, write_java_cases,
};
use std::path::PathBuf;

#[derive(Parser)]
#[command(about = "Extract queries and expected results from the Java test suite")]
struct Arguments {
    #[arg(long, value_name = "DIRECTORY", default_value_os_t = java_test_source_directory())]
    sources: PathBuf,
    #[arg(long, value_name = "DIRECTORY", default_value_os_t = java_case_directory())]
    output: PathBuf,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments = Arguments::parse();
    let extraction = extract_directory(&arguments.sources)?;
    write_java_cases(&arguments.output, &extraction.files)?;
    let cases = extraction.files.iter().map(|file| file.cases.len());
    println!(
        "{} cases from {} classes",
        cases.sum::<usize>(),
        extraction.files.len()
    );
    for (reason, count) in &extraction.skipped {
        println!("skipped {count}: {reason:?}");
    }
    Ok(())
}
