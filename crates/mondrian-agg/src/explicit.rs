use crate::{AggError, Result};
use mondrian_schema::{Schema, XmlDocument, XmlElement};
use regex::RegexBuilder;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RollupType {
    AverageFromSum,
    AverageFromAverage,
    SumFromAverage,
}

impl RollupType {
    fn parse(value: Option<&str>) -> Result<Option<Self>> {
        match value {
            None => Ok(None),
            Some("AvgFromSum") => Ok(Some(Self::AverageFromSum)),
            Some("AvgFromAvg") => Ok(Some(Self::AverageFromAverage)),
            Some("SumFromAvg") => Ok(Some(Self::SumFromAverage)),
            Some(value) => Err(AggError::InvalidDefinition(format!(
                "unknown rollupType {value:?}"
            ))),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExcludeRule {
    Name { name: String, ignore_case: bool },
    Pattern { pattern: String, ignore_case: bool },
}

impl ExcludeRule {
    fn parse(element: &XmlElement) -> Result<Self> {
        let ignore_case = ignore_case(element);
        if let Some(name) = element.attr("name") {
            Ok(Self::Name {
                name: name.to_owned(),
                ignore_case,
            })
        } else {
            Ok(Self::Pattern {
                pattern: required(element, "pattern")?.to_owned(),
                ignore_case,
            })
        }
    }

    pub fn matches(&self, table_name: &str) -> Result<bool> {
        match self {
            Self::Name { name, ignore_case } => Ok(if *ignore_case {
                name.eq_ignore_ascii_case(table_name)
            } else {
                name == table_name
            }),
            Self::Pattern {
                pattern,
                ignore_case,
            } => RegexBuilder::new(&format!("^(?:{pattern})$"))
                .case_insensitive(*ignore_case)
                .build()
                .map(|regex| regex.is_match(table_name))
                .map_err(|error| AggError::InvalidRegex {
                    pattern: pattern.clone(),
                    message: error.to_string(),
                }),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TableSelector {
    Name {
        name: String,
        ignore_case: bool,
        approximate_row_count: Option<u64>,
    },
    Pattern {
        pattern: String,
        ignore_case: bool,
        excludes: Vec<ExcludeRule>,
    },
}

impl TableSelector {
    pub fn matches(&self, table_name: &str) -> Result<bool> {
        match self {
            Self::Name {
                name, ignore_case, ..
            } => Ok(if *ignore_case {
                name.eq_ignore_ascii_case(table_name)
            } else {
                name == table_name
            }),
            Self::Pattern {
                pattern,
                ignore_case,
                excludes,
            } => {
                let matches = RegexBuilder::new(&format!("^(?:{pattern})$"))
                    .case_insensitive(*ignore_case)
                    .build()
                    .map_err(|error| AggError::InvalidRegex {
                        pattern: pattern.clone(),
                        message: error.to_string(),
                    })?
                    .is_match(table_name);
                if !matches {
                    return Ok(false);
                }
                for exclude in excludes {
                    if exclude.matches(table_name)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
        }
    }

    pub fn approximate_row_count(&self) -> Option<u64> {
        match self {
            Self::Name {
                approximate_row_count,
                ..
            } => *approximate_row_count,
            Self::Pattern { .. } => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExplicitMeasure {
    pub name: String,
    pub column: String,
    pub rollup_type: Option<RollupType>,
}

impl ExplicitMeasure {
    pub fn measure_name(&self) -> &str {
        identifier_last(&self.name)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExplicitLevel {
    pub name: String,
    pub column: String,
    pub collapsed: bool,
    pub ordinal_column: Option<String>,
    pub caption_column: Option<String>,
    pub properties: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExplicitAggregate {
    pub selector: TableSelector,
    pub fact_count_column: String,
    pub measure_fact_counts: BTreeMap<String, String>,
    pub ignore_columns: Vec<String>,
    pub foreign_keys: BTreeMap<String, String>,
    pub measures: Vec<ExplicitMeasure>,
    pub levels: Vec<ExplicitLevel>,
}

impl ExplicitAggregate {
    pub fn matches(&self, table_name: &str) -> Result<bool> {
        self.selector.matches(table_name)
    }

    pub fn ignores(&self, column: &str, ignore_case: bool) -> bool {
        self.ignore_columns.iter().any(|ignored| {
            if ignore_case {
                ignored.eq_ignore_ascii_case(column)
            } else {
                ignored == column
            }
        })
    }

    pub fn ignore_case(&self) -> bool {
        match self.selector {
            TableSelector::Name { ignore_case, .. }
            | TableSelector::Pattern { ignore_case, .. } => ignore_case,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExplicitRuleSet {
    pub excludes: Vec<ExcludeRule>,
    pub aggregates: Vec<ExplicitAggregate>,
}

impl ExplicitRuleSet {
    pub fn from_schema(schema: &Schema, cube_name: &str) -> Result<Self> {
        let cube = schema
            .document()
            .root
            .children_named("Cube")
            .find(|cube| {
                cube.attr("name")
                    .is_some_and(|name| name.eq_ignore_ascii_case(cube_name))
            })
            .ok_or_else(|| AggError::MissingCube(cube_name.to_owned()))?;
        Self::from_cube_element(cube)
    }

    pub fn from_xml(input: &str, cube_name: &str) -> Result<Self> {
        let document =
            XmlDocument::parse(input).map_err(|error| AggError::Xml(error.to_string()))?;
        let cube = document
            .root
            .children_named("Cube")
            .find(|cube| {
                cube.attr("name")
                    .is_some_and(|name| name.eq_ignore_ascii_case(cube_name))
            })
            .ok_or_else(|| AggError::MissingCube(cube_name.to_owned()))?;
        Self::from_cube_element(cube)
    }

    pub fn from_cube_element(cube: &XmlElement) -> Result<Self> {
        let table = cube
            .child("Table")
            .ok_or_else(|| AggError::UnsupportedFactRelation {
                cube: cube.attr("name").unwrap_or("?").to_owned(),
                relation: "non-Table".into(),
            })?;
        let excludes = table
            .children_named("AggExclude")
            .map(ExcludeRule::parse)
            .collect::<Result<Vec<_>>>()?;
        let aggregates = table
            .children()
            .filter(|child| matches!(child.name.as_str(), "AggName" | "AggPattern"))
            .map(parse_aggregate)
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            excludes,
            aggregates,
        })
    }

    pub fn is_excluded(&self, table_name: &str) -> Result<bool> {
        for exclude in &self.excludes {
            if exclude.matches(table_name)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn definition_for(&self, table_name: &str) -> Result<Option<&ExplicitAggregate>> {
        if self.is_excluded(table_name)? {
            return Ok(None);
        }
        for aggregate in self
            .aggregates
            .iter()
            .filter(|aggregate| matches!(aggregate.selector, TableSelector::Name { .. }))
        {
            if aggregate.matches(table_name)? {
                return Ok(Some(aggregate));
            }
        }
        for aggregate in self
            .aggregates
            .iter()
            .filter(|aggregate| matches!(aggregate.selector, TableSelector::Pattern { .. }))
        {
            if aggregate.matches(table_name)? {
                return Ok(Some(aggregate));
            }
        }
        Ok(None)
    }
}

fn parse_aggregate(element: &XmlElement) -> Result<ExplicitAggregate> {
    let ignore_case = ignore_case(element);
    let selector = if element.name == "AggName" {
        TableSelector::Name {
            name: required(element, "name")?.to_owned(),
            ignore_case,
            approximate_row_count: element
                .attr("approxRowCount")
                .and_then(|value| value.parse().ok()),
        }
    } else {
        TableSelector::Pattern {
            pattern: required(element, "pattern")?.to_owned(),
            ignore_case,
            excludes: element
                .children_named("AggExclude")
                .map(ExcludeRule::parse)
                .collect::<Result<_>>()?,
        }
    };
    let fact_count_column = element
        .child("AggFactCount")
        .map(|fact| required(fact, "column").map(str::to_owned))
        .transpose()?
        .unwrap_or_else(|| "fact_count".into());
    let mut measure_fact_counts = BTreeMap::new();
    for fact in element.children_named("AggMeasureFactCount") {
        measure_fact_counts.insert(
            required(fact, "factColumn")?.to_owned(),
            required(fact, "column")?.to_owned(),
        );
    }
    let foreign_keys = element
        .children_named("AggForeignKey")
        .map(|foreign_key| {
            Ok((
                required(foreign_key, "factColumn")?.to_owned(),
                required(foreign_key, "aggColumn")?.to_owned(),
            ))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    let measures = element
        .children_named("AggMeasure")
        .map(|measure| {
            Ok(ExplicitMeasure {
                name: required(measure, "name")?.to_owned(),
                column: required(measure, "column")?.to_owned(),
                rollup_type: RollupType::parse(measure.attr("rollupType"))?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let levels = element
        .children_named("AggLevel")
        .map(parse_level)
        .collect::<Result<Vec<_>>>()?;
    Ok(ExplicitAggregate {
        selector,
        fact_count_column,
        measure_fact_counts,
        ignore_columns: element
            .children_named("AggIgnoreColumn")
            .map(|ignore| required(ignore, "column").map(str::to_owned))
            .collect::<Result<Vec<_>>>()?,
        foreign_keys,
        measures,
        levels,
    })
}

fn parse_level(element: &XmlElement) -> Result<ExplicitLevel> {
    let mut properties = element
        .children_named("AggLevelProperty")
        .map(|property| {
            Ok((
                required(property, "name")?.to_owned(),
                required(property, "column")?.to_owned(),
            ))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    if let Some(name_column) = element.attr("nameColumn") {
        properties.insert("$name".to_owned(), name_column.to_owned());
    }
    Ok(ExplicitLevel {
        name: required(element, "name")?.to_owned(),
        column: required(element, "column")?.to_owned(),
        collapsed: element
            .attr("collapsed")
            .and_then(|value| value.parse().ok())
            .unwrap_or(true),
        ordinal_column: element.attr("ordinalColumn").map(str::to_owned),
        caption_column: element.attr("captionColumn").map(str::to_owned),
        properties,
    })
}

fn identifier_last(identifier: &str) -> &str {
    identifier
        .rsplit("].[")
        .next()
        .unwrap_or(identifier)
        .trim_start_matches('[')
        .trim_end_matches(']')
}

fn ignore_case(element: &XmlElement) -> bool {
    element
        .attr("ignoreCase")
        .and_then(|value| value.parse().ok())
        .unwrap_or(true)
}

fn required<'a>(element: &'a XmlElement, name: &str) -> Result<&'a str> {
    element.attr(name).ok_or_else(|| {
        AggError::InvalidDefinition(format!(
            "{} is missing required attribute {name}",
            element.name
        ))
    })
}

#[cfg(test)]
mod tests;
