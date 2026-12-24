use crate::{
    AggregateRule, Aggregator, ExplicitAggregate, ExplicitRuleSet, FactMeasure, FactModel,
    HierarchyModel, LevelModel, RollupType, RuleSet, TableMetadata,
};
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiagnosticSeverity {
    Warning,
    Error,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub severity: DiagnosticSeverity,
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Rollup {
    Sum,
    Count,
    Minimum,
    Maximum,
    AverageFromSum,
    AverageFromAverage,
    SumFromAverage,
    DistinctCount,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MeasureMatch {
    pub measure_name: String,
    pub source_column: Option<String>,
    pub aggregate_column: String,
    pub fact_count_column: String,
    pub rollup: Rollup,
    pub rollable_levels: BTreeSet<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ForeignKeyMatch {
    pub fact_column: String,
    pub aggregate_column: String,
    pub dimensions: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LevelMatch {
    pub hierarchy_name: String,
    pub level_name: String,
    pub aggregate_column: String,
    pub collapsed: bool,
    pub ordinal_column: Option<String>,
    pub caption_column: Option<String>,
    pub properties: BTreeMap<String, String>,
}

impl LevelMatch {
    pub fn id(&self) -> String {
        format!("[{}].[{}]", self.hierarchy_name, self.level_name)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AggregateMatch {
    pub table_name: String,
    pub fact_count_column: String,
    pub measures: Vec<MeasureMatch>,
    pub foreign_keys: Vec<ForeignKeyMatch>,
    pub levels: Vec<LevelMatch>,
    pub ignored_columns: Vec<String>,
    pub available_levels: BTreeSet<String>,
    pub approximate_row_count: Option<u64>,
    pub explicit: bool,
}

impl AggregateMatch {
    pub fn measure(&self, name: &str) -> Option<&MeasureMatch> {
        self.measures
            .iter()
            .find(|measure| measure.measure_name.eq_ignore_ascii_case(name))
    }

    pub fn supports(&self, requirement: &AggregateRequirement) -> bool {
        if requirement
            .measures
            .iter()
            .any(|name| self.measure(name).is_none())
        {
            return false;
        }
        if requirement
            .levels
            .iter()
            .any(|level| !contains_ignore_case(&self.available_levels, level))
        {
            return false;
        }
        let extra_levels = self
            .available_levels
            .iter()
            .filter(|level| !contains_ignore_case(&requirement.levels, level))
            .cloned()
            .collect::<BTreeSet<_>>();
        requirement.measures.iter().all(|name| {
            self.measure(name).is_some_and(|measure| {
                measure.rollup != Rollup::DistinctCount
                    || extra_levels
                        .iter()
                        .all(|level| contains_ignore_case(&measure.rollable_levels, level))
            })
        })
    }

    pub fn select_best(
        matches: &[AggregateMatch],
        requirement: &AggregateRequirement,
    ) -> Option<AggregateMatch> {
        matches
            .iter()
            .filter(|candidate| candidate.supports(requirement))
            .min_by_key(|candidate| {
                (
                    candidate.approximate_row_count.unwrap_or(u64::MAX),
                    candidate
                        .available_levels
                        .len()
                        .saturating_sub(requirement.levels.len()),
                    candidate.measures.len(),
                    candidate.table_name.clone(),
                )
            })
            .cloned()
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AggregateRequirement {
    pub measures: BTreeSet<String>,
    pub levels: BTreeSet<String>,
}

impl AggregateRequirement {
    pub fn new(measures: &[&str], levels: &[&str]) -> Self {
        Self {
            measures: measures.iter().map(|value| (*value).to_owned()).collect(),
            levels: levels.iter().map(|value| (*value).to_owned()).collect(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recognition {
    pub table_name: String,
    pub aggregate: Option<AggregateMatch>,
    pub diagnostics: Vec<Diagnostic>,
}

impl Recognition {
    pub fn is_match(&self) -> bool {
        self.aggregate.is_some()
    }

    pub fn errors(&self) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error)
    }

    pub fn warnings(&self) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == DiagnosticSeverity::Warning)
    }

    fn error(&mut self, code: &str, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic {
            severity: DiagnosticSeverity::Error,
            code: code.to_owned(),
            message: message.into(),
        });
    }

    fn warning(&mut self, code: &str, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic {
            severity: DiagnosticSeverity::Warning,
            code: code.to_owned(),
            message: message.into(),
        });
    }
}

#[derive(Clone, Copy)]
enum RecognitionMode<'a> {
    Default(&'a AggregateRule),
    Explicit(&'a ExplicitAggregate),
}

pub struct AggregateRecognizer {
    pub fact: FactModel,
    pub rules: RuleSet,
    pub rule_tag: Option<String>,
    pub explicit: ExplicitRuleSet,
}

impl AggregateRecognizer {
    pub fn new(fact: FactModel, rules: RuleSet) -> Self {
        Self {
            fact,
            rules,
            rule_tag: None,
            explicit: ExplicitRuleSet::default(),
        }
    }

    pub fn with_rule_tag(mut self, rule_tag: impl Into<String>) -> Self {
        self.rule_tag = Some(rule_tag.into());
        self
    }

    pub fn with_explicit(mut self, explicit: ExplicitRuleSet) -> Self {
        self.explicit = explicit;
        self
    }

    pub fn recognize(&self, candidate: &TableMetadata) -> crate::Result<Recognition> {
        let mut recognition = Recognition {
            table_name: candidate.name.clone(),
            aggregate: None,
            diagnostics: Vec::new(),
        };
        if self.explicit.is_excluded(&candidate.name)? {
            recognition.warning(
                "excluded-table",
                format!(
                    "aggregate table '{}' is explicitly excluded",
                    candidate.name
                ),
            );
            return Ok(recognition);
        }
        if let Some(explicit) = self.explicit.definition_for(&candidate.name)? {
            return self.recognize_inner(candidate, RecognitionMode::Explicit(explicit));
        }
        let rule = self.rules.selected_rule(self.rule_tag.as_deref())?;
        if !rule.matches_table(&self.fact.fact_table_name, &candidate.name)? {
            recognition.warning(
                "table-name-mismatch",
                format!(
                    "table '{}' does not match aggregate rule '{}' for fact table '{}'",
                    candidate.name, rule.tag, self.fact.fact_table_name
                ),
            );
            return Ok(recognition);
        }
        self.recognize_inner(candidate, RecognitionMode::Default(rule))
    }

    pub fn recognize_all(&self, candidates: &[TableMetadata]) -> crate::Result<Vec<Recognition>> {
        candidates
            .iter()
            .map(|candidate| self.recognize(candidate))
            .collect()
    }

    fn recognize_inner(
        &self,
        candidate: &TableMetadata,
        mode: RecognitionMode<'_>,
    ) -> crate::Result<Recognition> {
        let mut result = Recognition {
            table_name: candidate.name.clone(),
            aggregate: None,
            diagnostics: Vec::new(),
        };
        let explicit = matches!(mode, RecognitionMode::Explicit(_));
        let ignore_case = match mode {
            RecognitionMode::Explicit(definition) => definition.ignore_case(),
            RecognitionMode::Default(_) => true,
        };
        let mut ignored = HashSet::new();
        let mut used = HashSet::new();
        for column in &candidate.columns {
            let ignore = match mode {
                RecognitionMode::Default(rule) => rule.ignores(&column.name)?,
                RecognitionMode::Explicit(definition) => {
                    definition.ignores(&column.name, ignore_case)
                }
            };
            if ignore {
                ignored.insert(normalize(&column.name));
            }
        }

        let fact_count_column = match mode {
            RecognitionMode::Default(rule) => {
                let mut matches = Vec::new();
                for column in &candidate.columns {
                    if ignored.contains(&normalize(&column.name)) {
                        continue;
                    }
                    if rule.fact_count_match.matches_fact_count(&column.name)? {
                        if !column.data_type.is_numeric() {
                            result.error(
                                "non-numeric-fact-count",
                                format!(
                                    "fact count column '{}.{}' is not numeric",
                                    candidate.name, column.name
                                ),
                            );
                        }
                        matches.push(column);
                    }
                }
                if matches.len() != 1 {
                    result.error(
                        "fact-count-cardinality",
                        format!(
                            "aggregate table '{}' has {} fact count columns; expected exactly one",
                            candidate.name,
                            matches.len()
                        ),
                    );
                }
                matches.first().map(|column| column.name.clone())
            }
            RecognitionMode::Explicit(definition) => {
                let matches = candidate
                    .columns
                    .iter()
                    .filter(|column| {
                        !ignored.contains(&normalize(&column.name))
                            && column
                                .name
                                .eq_ignore_ascii_case(&definition.fact_count_column)
                    })
                    .collect::<Vec<_>>();
                if matches.len() != 1 {
                    result.error(
                        "fact-count-cardinality",
                        format!(
                            "aggregate table '{}' has {} columns matching declared fact count '{}'",
                            candidate.name,
                            matches.len(),
                            definition.fact_count_column
                        ),
                    );
                }
                for column in &matches {
                    if !column.data_type.is_numeric() {
                        result.error(
                            "non-numeric-fact-count",
                            format!(
                                "fact count column '{}.{}' is not numeric",
                                candidate.name, column.name
                            ),
                        );
                    }
                }
                matches.first().map(|column| column.name.clone())
            }
        };
        let fact_count_column = fact_count_column.unwrap_or_else(|| "fact_count".to_owned());
        if let Some(column) = candidate.column(&fact_count_column) {
            used.insert(normalize(&column.name));
        }

        let mut measures = Vec::new();
        match mode {
            RecognitionMode::Default(rule) => {
                for measure in &self.fact.measures {
                    let Some(source_column) = &measure.column else {
                        result.warning(
                            "unsupported-measure-expression",
                            format!("measure '{}' has no simple column and cannot be matched by default rules", measure.name),
                        );
                        continue;
                    };
                    let mut matches = Vec::new();
                    for column in &candidate.columns {
                        if ignored.contains(&normalize(&column.name)) {
                            continue;
                        }
                        if rule.measure_map.matches_measure(
                            &measure.name,
                            source_column,
                            measure.aggregator.rule_name(),
                            &column.name,
                        )? {
                            matches.push(column);
                        }
                    }
                    if matches.len() > 1 {
                        result.error(
                            "multiple-measure-columns",
                            format!(
                                "measure '{}' matches {} aggregate columns in '{}'",
                                measure.name,
                                matches.len(),
                                candidate.name
                            ),
                        );
                    }
                    if let Some(column) = matches.first() {
                        measures.push(self.make_measure(
                            measure,
                            &column.name,
                            &fact_count_column,
                            None,
                        ));
                        used.insert(normalize(&column.name));
                    }
                }
            }
            RecognitionMode::Explicit(definition) => {
                for declared in &definition.measures {
                    let Some(measure) = self.fact.measure(declared.measure_name()) else {
                        result.error(
                            "unknown-measure",
                            format!(
                                "explicit aggregate '{}' refers to unknown measure '{}'",
                                candidate.name, declared.name
                            ),
                        );
                        continue;
                    };
                    let Some(column) = candidate.column(&declared.column) else {
                        result.warning(
                            "missing-measure-column",
                            format!(
                                "declared measure column '{}' is absent from '{}'",
                                declared.column, candidate.name
                            ),
                        );
                        continue;
                    };
                    if ignored.contains(&normalize(&column.name)) {
                        continue;
                    }
                    let rollup = declared.rollup_type.map(|rollup| match rollup {
                        RollupType::AverageFromSum => Rollup::AverageFromSum,
                        RollupType::AverageFromAverage => Rollup::AverageFromAverage,
                        RollupType::SumFromAverage => Rollup::SumFromAverage,
                    });
                    measures.push(self.make_measure(
                        measure,
                        &column.name,
                        &fact_count_column,
                        rollup,
                    ));
                    used.insert(normalize(&column.name));
                }
                for measure in &self.fact.measures {
                    if measures
                        .iter()
                        .any(|matched| matched.measure_name == measure.name)
                    {
                        continue;
                    }
                    let Some(source) = &measure.column else {
                        continue;
                    };
                    if self
                        .fact
                        .dimensions_for_foreign_key(source)
                        .next()
                        .is_none()
                    {
                        continue;
                    }
                    if let Some(aggregate_column) = definition.foreign_keys.get(source) {
                        if let Some(column) = candidate.column(aggregate_column) {
                            measures.push(self.make_measure(
                                measure,
                                &column.name,
                                &fact_count_column,
                                None,
                            ));
                            used.insert(normalize(&column.name));
                        }
                    }
                }
            }
        }
        self.generate_implied_measures(&mut measures, &fact_count_column);
        if measures.is_empty() {
            result.error(
                "no-measures",
                format!(
                    "aggregate table '{}' has no recognized measures",
                    candidate.name
                ),
            );
        }

        for measure in &mut measures {
            let specific = match mode {
                RecognitionMode::Default(_) => {
                    let base = candidate
                        .column(&measure.aggregate_column)
                        .map(|column| column.name.as_str())
                        .unwrap_or(&measure.aggregate_column);
                    [
                        format!("{base}_{fact_count_column}"),
                        format!("{fact_count_column}_{base}"),
                    ]
                    .into_iter()
                    .find(|name| candidate.column(name).is_some())
                }
                RecognitionMode::Explicit(definition) => definition
                    .measure_fact_counts
                    .get(&measure.aggregate_column)
                    .cloned()
                    .or_else(|| {
                        definition
                            .measure_fact_counts
                            .iter()
                            .find(|(measure_column, _)| {
                                measure_column.eq_ignore_ascii_case(&measure.aggregate_column)
                            })
                            .map(|(_, count)| count.clone())
                    }),
            };
            if let Some(specific) = specific {
                if let Some(column) = candidate.column(&specific) {
                    measure.fact_count_column = column.name.clone();
                    used.insert(normalize(&column.name));
                }
            }
        }

        let mut foreign_keys = Vec::new();
        let mut lost_foreign_keys = HashSet::new();
        let grouped_dimensions = self.group_dimensions();
        for (foreign_key, dimensions) in &grouped_dimensions {
            let aggregate_column = match mode {
                RecognitionMode::Default(rule) => {
                    let matches = candidate
                        .columns
                        .iter()
                        .filter(|column| !ignored.contains(&normalize(&column.name)))
                        .map(|column| {
                            rule.foreign_key_match
                                .matches(foreign_key, &column.name)
                                .map(|matches| (column, matches))
                        })
                        .collect::<crate::Result<Vec<_>>>()?
                        .into_iter()
                        .filter_map(|(column, matches)| matches.then_some(column))
                        .collect::<Vec<_>>();
                    if matches.len() > 1 {
                        result.error(
                            "multiple-foreign-key-columns",
                            format!(
                                "fact foreign key '{foreign_key}' matches {} aggregate columns",
                                matches.len()
                            ),
                        );
                    }
                    matches.first().map(|column| column.name.clone())
                }
                RecognitionMode::Explicit(definition) => definition
                    .foreign_keys
                    .get(foreign_key)
                    .and_then(|name| candidate.column(name))
                    .map(|column| column.name.clone()),
            };
            if let Some(aggregate_column) = aggregate_column {
                used.insert(normalize(&aggregate_column));
                foreign_keys.push(ForeignKeyMatch {
                    fact_column: foreign_key.clone(),
                    aggregate_column,
                    dimensions: dimensions.clone(),
                });
            } else {
                lost_foreign_keys.insert(normalize(foreign_key));
            }
        }

        let mut levels = Vec::new();
        for dimension in &self.fact.dimensions {
            if !dimension.foreign_key.is_empty()
                && !lost_foreign_keys.contains(&normalize(&dimension.foreign_key))
            {
                continue;
            }
            for hierarchy in &dimension.hierarchies {
                self.match_hierarchy_levels(
                    candidate,
                    &mode,
                    hierarchy,
                    &ignored,
                    &mut used,
                    &mut levels,
                    &mut result,
                )?;
            }
        }

        let mut ignored_columns = candidate
            .columns
            .iter()
            .filter(|column| ignored.contains(&normalize(&column.name)))
            .map(|column| column.name.clone())
            .collect::<Vec<_>>();
        let mut unused = candidate
            .columns
            .iter()
            .filter(|column| {
                !ignored.contains(&normalize(&column.name))
                    && !used.contains(&normalize(&column.name))
            })
            .map(|column| column.name.clone())
            .collect::<Vec<_>>();
        unused.sort();
        for column in unused {
            result.warning(
                "unused-column",
                format!(
                    "aggregate column '{}.{column}' has no recognized usage and will be ignored",
                    candidate.name
                ),
            );
            ignored_columns.push(column);
        }
        ignored_columns.sort();
        let available_levels = self.available_levels(&foreign_keys, &levels);
        if result.errors().next().is_none() {
            let row_count = match mode {
                RecognitionMode::Explicit(definition) => candidate
                    .approximate_row_count
                    .or_else(|| definition.selector.approximate_row_count()),
                RecognitionMode::Default(_) => candidate.approximate_row_count,
            };
            result.aggregate = Some(AggregateMatch {
                table_name: candidate.name.clone(),
                fact_count_column,
                measures,
                foreign_keys,
                levels,
                ignored_columns,
                available_levels,
                approximate_row_count: row_count,
                explicit,
            });
        }
        Ok(result)
    }

    fn make_measure(
        &self,
        measure: &FactMeasure,
        aggregate_column: &str,
        fact_count_column: &str,
        override_rollup: Option<Rollup>,
    ) -> MeasureMatch {
        let rollup = override_rollup.unwrap_or(match measure.aggregator {
            Aggregator::Sum => Rollup::Sum,
            Aggregator::Average => Rollup::AverageFromSum,
            Aggregator::Count => Rollup::Count,
            Aggregator::Minimum => Rollup::Minimum,
            Aggregator::Maximum => Rollup::Maximum,
            Aggregator::DistinctCount => Rollup::DistinctCount,
        });
        let mut rollable_levels = BTreeSet::new();
        if measure.aggregator == Aggregator::DistinctCount {
            if let Some(column) = &measure.column {
                for dimension in self.fact.dimensions_for_foreign_key(column) {
                    rollable_levels.extend(dimension.level_ids());
                }
            }
        }
        MeasureMatch {
            measure_name: measure.name.clone(),
            source_column: measure.column.clone(),
            aggregate_column: aggregate_column.to_owned(),
            fact_count_column: fact_count_column.to_owned(),
            rollup,
            rollable_levels,
        }
    }

    fn generate_implied_measures(&self, measures: &mut Vec<MeasureMatch>, fact_count_column: &str) {
        let facts = self.fact.measures.clone();
        for fact in facts {
            if measures
                .iter()
                .any(|measure| measure.measure_name == fact.name)
            {
                continue;
            }
            let Some(column) = &fact.column else {
                continue;
            };
            let sibling_aggregator = match fact.aggregator {
                Aggregator::Average => Aggregator::Sum,
                Aggregator::Sum => Aggregator::Average,
                _ => continue,
            };
            let sibling = self.fact.measures.iter().find(|candidate| {
                candidate.column.as_ref() == Some(column)
                    && candidate.aggregator == sibling_aggregator
            });
            let Some(sibling) = sibling else {
                continue;
            };
            let Some(existing) = measures
                .iter()
                .find(|measure| measure.measure_name == sibling.name)
                .cloned()
            else {
                continue;
            };
            let rollup = match fact.aggregator {
                Aggregator::Average => Rollup::AverageFromSum,
                Aggregator::Sum if existing.rollup == Rollup::AverageFromAverage => {
                    Rollup::SumFromAverage
                }
                Aggregator::Sum => Rollup::SumFromAverage,
                _ => continue,
            };
            measures.push(self.make_measure(
                &fact,
                &existing.aggregate_column,
                fact_count_column,
                Some(rollup),
            ));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn match_hierarchy_levels(
        &self,
        candidate: &TableMetadata,
        mode: &RecognitionMode<'_>,
        hierarchy: &HierarchyModel,
        ignored: &HashSet<String>,
        used: &mut HashSet<String>,
        output: &mut Vec<LevelMatch>,
        result: &mut Recognition,
    ) -> crate::Result<()> {
        let mut matches = Vec::new();
        for level in &hierarchy.levels {
            match mode {
                RecognitionMode::Default(rule) => {
                    let mut found = None;
                    for column in &candidate.columns {
                        if ignored.contains(&normalize(&column.name)) {
                            continue;
                        }
                        if rule.level_map.matches_level(
                            hierarchy.usage_prefix.as_deref(),
                            &hierarchy.name,
                            &level.name,
                            &level.column,
                            &column.name,
                        )? {
                            found = Some((level, column.name.clone(), None));
                            break;
                        }
                    }
                    if let Some(found) = found {
                        matches.push(found);
                    }
                }
                RecognitionMode::Explicit(definition) => {
                    let declared = definition.levels.iter().find(|declared| {
                        declared.name.eq_ignore_ascii_case(&level.unique_name())
                            || declared.name.eq_ignore_ascii_case(&format!(
                                "[{}].[{}]",
                                level.dimension_name, level.name
                            ))
                    });
                    if let Some(declared) = declared {
                        if let Some(column) = candidate.column(&declared.column) {
                            matches.push((level, column.name.clone(), Some(declared)));
                        }
                    }
                }
            }
        }
        if matches.is_empty() {
            return Ok(());
        }
        matches.sort_by_key(|(level, _, _)| level.depth);
        let force_collapse = matches.iter().enumerate().any(|(index, (_, _, declared))| {
            index > 0 && declared.is_some_and(|declared| !declared.collapsed)
        });
        if force_collapse {
            result.warning(
                "forced-collapse",
                format!(
                    "hierarchy '{}' has a non-collapsed level whose parent is present; all matched levels will be collapsed",
                    hierarchy.name
                ),
            );
        }
        for (index, (level, column, declared)) in matches.iter().enumerate() {
            if index > 0 && level.depth != matches[index - 1].0.depth + 1 {
                result.error(
                    "missing-parent-level",
                    format!(
                        "aggregate column '{column}' maps to '{}' but its parent level is absent",
                        level.unique_name()
                    ),
                );
            }
            let collapsed = match (mode, declared) {
                (RecognitionMode::Default(_), _) => index > 0 || level.depth == 1,
                (RecognitionMode::Explicit(_), Some(declared)) => {
                    if index == 0 && level.depth > 1 && declared.collapsed {
                        result.error(
                            "invalid-collapsed-level",
                            format!(
                                "level '{}' is marked collapsed but its parent is absent",
                                level.unique_name()
                            ),
                        );
                    }
                    force_collapse || declared.collapsed
                }
                (RecognitionMode::Explicit(_), None) => true,
            };
            let declared_non_collapsed = declared.is_some_and(|declared| !declared.collapsed);
            if (!collapsed || declared_non_collapsed) && !level.unique_members {
                result.error(
                    "non-collapsed-not-unique",
                    format!(
                        "non-collapsed level '{}' does not have unique members",
                        level.unique_name()
                    ),
                );
            }
            if output
                .iter()
                .any(|existing: &LevelMatch| existing.aggregate_column.eq_ignore_ascii_case(column))
            {
                result.error(
                    "duplicate-level-column",
                    format!("aggregate column '{column}' maps to multiple levels"),
                );
            }
            let mut ordinal_column = None;
            let mut caption_column = None;
            let mut properties = BTreeMap::new();
            if let Some(declared) = declared {
                ordinal_column = self.resolve_extra_column(
                    candidate,
                    declared.ordinal_column.as_deref(),
                    used,
                    result,
                );
                caption_column = self.resolve_extra_column(
                    candidate,
                    declared.caption_column.as_deref(),
                    used,
                    result,
                );
                for (name, extra) in &declared.properties {
                    if let Some(extra) =
                        self.resolve_extra_column(candidate, Some(extra), used, result)
                    {
                        properties.insert(name.clone(), extra);
                    }
                }
            }
            used.insert(normalize(column));
            output.push(LevelMatch {
                hierarchy_name: hierarchy.name.clone(),
                level_name: level.name.clone(),
                aggregate_column: column.clone(),
                collapsed,
                ordinal_column,
                caption_column,
                properties,
            });
        }
        Ok(())
    }

    fn resolve_extra_column(
        &self,
        candidate: &TableMetadata,
        name: Option<&str>,
        used: &mut HashSet<String>,
        result: &mut Recognition,
    ) -> Option<String> {
        let name = name?;
        let column = candidate.column(name).or_else(|| {
            result.error(
                "missing-level-extra",
                format!(
                    "declared level extra column '{name}' is absent from '{}'",
                    candidate.name
                ),
            );
            None
        })?;
        used.insert(normalize(&column.name));
        Some(column.name.clone())
    }

    fn group_dimensions(&self) -> BTreeMap<String, Vec<String>> {
        let mut groups = BTreeMap::new();
        for dimension in &self.fact.dimensions {
            if dimension.foreign_key.is_empty() {
                continue;
            }
            groups
                .entry(dimension.foreign_key.clone())
                .or_insert_with(Vec::new)
                .push(dimension.name.clone());
        }
        groups
    }

    fn available_levels(
        &self,
        foreign_keys: &[ForeignKeyMatch],
        levels: &[LevelMatch],
    ) -> BTreeSet<String> {
        let mut available = BTreeSet::new();
        for foreign_key in foreign_keys {
            for dimension in self
                .fact
                .dimensions_for_foreign_key(&foreign_key.fact_column)
            {
                available.extend(dimension.level_ids());
            }
        }
        for level_match in levels {
            available.insert(level_match.id());
            if !level_match.collapsed {
                for dimension in &self.fact.dimensions {
                    for hierarchy in &dimension.hierarchies {
                        if hierarchy.name != level_match.hierarchy_name {
                            continue;
                        }
                        for level in &hierarchy.levels {
                            if level.name == level_match.level_name {
                                available.extend(
                                    hierarchy
                                        .levels
                                        .iter()
                                        .filter(|parent| parent.depth < level.depth)
                                        .map(LevelModel::id),
                                );
                            }
                        }
                    }
                }
            }
        }
        available
    }
}

fn normalize(value: &str) -> String {
    value.to_ascii_lowercase()
}

fn contains_ignore_case(values: &BTreeSet<String>, expected: &str) -> bool {
    values
        .iter()
        .any(|value| value.eq_ignore_ascii_case(expected))
}

#[cfg(test)]
mod tests;
