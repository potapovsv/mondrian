//! Expected results taken from the assertions of the Java test suite.
//!
//! `extract` reads the Java sources, `model` keeps the cases in TOML files and `check` compares
//! them with the output of the Rust engine.

mod check;
mod extract;
mod lexer;
mod model;

pub use check::{CaseOutcome, CaseStatus, check_output, render_result};
pub use extract::{Extraction, SkipReason, extract_directory, extract_source};
pub use model::{
    CaseFile, CaseKind, JavaCase, JavaCaseError, Requirement, java_case_directory,
    java_test_source_directory, load_java_cases, to_toml, write_java_cases,
};
