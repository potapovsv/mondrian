use crate::{AggError, Result};
use mondrian_schema::{CubeDimension, Dimension, Hierarchy, Relation, Schema};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Aggregator {
    Sum,
    Average,
    Count,
    Minimum,
    Maximum,
    DistinctCount,
}

impl Aggregator {
    pub fn parse(value: &str) -> Self {
        match value.to_ascii_lowercase().as_str() {
            "sum" => Self::Sum,
            "avg" | "average" => Self::Average,
            "count" => Self::Count,
            "min" => Self::Minimum,
            "max" => Self::Maximum,
            "distinct-count" | "distinct_count" | "distinctcount" => Self::DistinctCount,
            _ => Self::Sum,
        }
    }

    pub fn rule_name(self) -> &'static str {
        match self {
            Self::Sum => "sum",
            Self::Average => "avg",
            Self::Count => "count",
            Self::Minimum => "min",
            Self::Maximum => "max",
            Self::DistinctCount => "distinct-count",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FactMeasure {
    pub name: String,
    pub column: Option<String>,
    pub aggregator: Aggregator,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LevelModel {
    pub dimension_name: String,
    pub hierarchy_name: String,
    pub name: String,
    pub column: String,
    pub depth: usize,
    pub unique_members: bool,
    pub name_column: Option<String>,
    pub ordinal_column: Option<String>,
    pub caption_column: Option<String>,
    pub properties: BTreeMap<String, String>,
}

impl LevelModel {
    pub fn unique_name(&self) -> String {
        format!("[{}].[{}]", self.hierarchy_name, self.name)
    }

    pub fn id(&self) -> String {
        self.unique_name()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HierarchyModel {
    pub name: String,
    pub usage_prefix: Option<String>,
    pub levels: Vec<LevelModel>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DimensionModel {
    pub name: String,
    pub foreign_key: String,
    pub hierarchies: Vec<HierarchyModel>,
}

impl DimensionModel {
    pub fn level_ids(&self) -> impl Iterator<Item = String> + '_ {
        self.hierarchies
            .iter()
            .flat_map(|hierarchy| hierarchy.levels.iter().map(LevelModel::id))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FactModel {
    pub cube_name: String,
    pub fact_table_name: String,
    pub fact_table_alias: Option<String>,
    pub measures: Vec<FactMeasure>,
    pub dimensions: Vec<DimensionModel>,
}

impl FactModel {
    pub fn from_schema(schema: &Schema, cube_name: &str) -> Result<Self> {
        let cube = schema
            .cube(cube_name)
            .ok_or_else(|| AggError::MissingCube(cube_name.to_owned()))?;
        let table = match &cube.fact {
            Relation::Table(table) => table,
            Relation::Join(_) => {
                return Err(AggError::UnsupportedFactRelation {
                    cube: cube.name.clone(),
                    relation: "Join".into(),
                });
            }
        };
        let mut dimensions = Vec::new();
        for usage in &cube.dimensions {
            let (dimension, foreign_key, usage_name) = match usage {
                CubeDimension::Private(dimension) => (
                    dimension,
                    dimension.foreign_key.clone().unwrap_or_default(),
                    dimension.name.clone(),
                ),
                CubeDimension::Shared {
                    name,
                    source,
                    foreign_key,
                } => {
                    let dimension = schema.dimension(source).ok_or_else(|| {
                        AggError::InvalidDefinition(format!(
                            "cube '{}' refers to missing dimension '{source}'",
                            cube.name
                        ))
                    })?;
                    (dimension, foreign_key.clone(), name.clone())
                }
            };
            dimensions.push(convert_dimension(dimension, &usage_name, foreign_key));
        }
        Ok(Self {
            cube_name: cube.name.clone(),
            fact_table_name: table.name.clone(),
            fact_table_alias: table.alias.clone(),
            measures: cube
                .measures
                .iter()
                .map(|measure| FactMeasure {
                    name: measure.name.clone(),
                    column: measure.column.clone(),
                    aggregator: Aggregator::parse(&measure.aggregator),
                })
                .collect(),
            dimensions,
        })
    }

    pub fn measure(&self, name: &str) -> Option<&FactMeasure> {
        self.measures
            .iter()
            .find(|measure| measure.name.eq_ignore_ascii_case(name))
    }

    pub fn dimensions_for_foreign_key(
        &self,
        foreign_key: &str,
    ) -> impl Iterator<Item = &DimensionModel> {
        self.dimensions
            .iter()
            .filter(move |dimension| dimension.foreign_key.eq_ignore_ascii_case(foreign_key))
    }
}

fn convert_dimension(
    dimension: &Dimension,
    usage_name: &str,
    foreign_key: String,
) -> DimensionModel {
    DimensionModel {
        name: usage_name.to_owned(),
        foreign_key,
        hierarchies: dimension
            .hierarchies
            .iter()
            .map(|hierarchy| convert_hierarchy(hierarchy, usage_name))
            .collect(),
    }
}

fn convert_hierarchy(hierarchy: &Hierarchy, dimension_name: &str) -> HierarchyModel {
    let name = hierarchy.display_name(dimension_name);
    HierarchyModel {
        name: name.clone(),
        usage_prefix: None,
        levels: hierarchy
            .levels
            .iter()
            .enumerate()
            .map(|(index, level)| LevelModel {
                dimension_name: dimension_name.to_owned(),
                hierarchy_name: name.clone(),
                name: level.name.clone(),
                column: level.column.clone(),
                depth: index + 1,
                unique_members: level.unique_members,
                name_column: level.name_column.clone(),
                ordinal_column: level.ordinal_column.clone(),
                caption_column: level.caption_column.clone(),
                properties: level
                    .properties
                    .iter()
                    .filter_map(|property| {
                        property
                            .column
                            .as_ref()
                            .map(|column| (property.name.clone(), column.clone()))
                    })
                    .collect(),
            })
            .collect(),
    }
}
