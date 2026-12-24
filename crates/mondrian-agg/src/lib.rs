mod error;
mod explicit;
mod metadata;
mod model;
mod recognizer;
mod rules;

pub use error::{AggError, Result};
pub use explicit::{
    ExcludeRule, ExplicitAggregate, ExplicitLevel, ExplicitMeasure, ExplicitRuleSet, RollupType,
    TableSelector,
};
pub use metadata::{ColumnType, TableColumn, TableMetadata};
pub use model::{Aggregator, DimensionModel, FactMeasure, FactModel, HierarchyModel, LevelModel};
pub use recognizer::{
    AggregateMatch, AggregateRecognizer, AggregateRequirement, Diagnostic, DiagnosticSeverity,
    ForeignKeyMatch, LevelMatch, MeasureMatch, Recognition, Rollup,
};
pub use rules::{AggregateRule, CharCase, ColumnMap, NameMatcher, RegexTemplate, RuleSet};
