use crate::{XmlDocument, XmlElement};
use mondrian::{Error, Result};
use std::collections::HashSet;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct Schema {
    pub name: String,
    pub description: Option<String>,
    pub default_role: Option<String>,
    pub dimensions: Vec<Dimension>,
    pub cubes: Vec<Cube>,
    document: XmlDocument,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cube {
    pub name: String,
    pub default_measure: Option<String>,
    pub fact: Relation,
    pub dimensions: Vec<CubeDimension>,
    pub measures: Vec<Measure>,
    pub calculated_members: Vec<CalculatedMember>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CubeDimension {
    Shared {
        name: String,
        source: String,
        foreign_key: String,
    },
    Private(Dimension),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Dimension {
    pub name: String,
    pub dimension_type: Option<String>,
    pub foreign_key: Option<String>,
    pub hierarchies: Vec<Hierarchy>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hierarchy {
    pub name: Option<String>,
    pub has_all: bool,
    pub all_member_name: Option<String>,
    pub primary_key: Option<String>,
    pub primary_key_table: Option<String>,
    pub default_member: Option<String>,
    pub relation: Option<Relation>,
    pub levels: Vec<Level>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Relation {
    Table(Table),
    Join(Join),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub name: String,
    pub schema: Option<String>,
    pub alias: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Join {
    pub left_key: String,
    pub right_key: String,
    pub left_alias: Option<String>,
    pub right_alias: Option<String>,
    pub left: Box<Relation>,
    pub right: Box<Relation>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Level {
    pub name: String,
    pub table: Option<String>,
    pub column: String,
    pub name_column: Option<String>,
    pub ordinal_column: Option<String>,
    pub caption_column: Option<String>,
    pub value_type: Option<String>,
    pub unique_members: bool,
    pub level_type: Option<String>,
    pub hide_member_if: Option<String>,
    /// Column of the parent key; it makes the level a parent-child hierarchy.
    pub parent_column: Option<String>,
    pub properties: Vec<Property>,
    pub name_expression: Option<MeasureExpression>,
    pub ordinal_expression: Option<MeasureExpression>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Property {
    pub name: String,
    pub column: Option<String>,
    pub value_type: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Measure {
    pub name: String,
    pub column: Option<String>,
    pub aggregator: String,
    pub format_string: Option<String>,
    pub visible: bool,
    pub expression: Option<MeasureExpression>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MeasureExpression {
    pub statements: Vec<SqlExpression>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SqlExpression {
    pub dialect: String,
    pub sql: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CalculatedMember {
    pub name: String,
    pub dimension: String,
    pub formula: String,
    pub format_string: Option<String>,
    pub caption: Option<String>,
    pub visible: bool,
    pub solve_order: i32,
}

impl Schema {
    pub fn parse(input: &str) -> Result<Self> {
        let document = XmlDocument::parse(input)?;
        if document.root.name != "Schema" {
            return Err(Error::Schema(format!(
                "expected Schema root, found {}",
                document.root.name
            )));
        }
        let name = required(&document.root, "name")?.to_owned();
        let dimensions = document
            .root
            .children_named("Dimension")
            .map(Dimension::from_xml)
            .collect::<Result<_>>()?;
        let cubes = document
            .root
            .children_named("Cube")
            .map(Cube::from_xml)
            .collect::<Result<_>>()?;
        let schema = Self {
            name,
            description: attr(&document.root, "description"),
            default_role: attr(&document.root, "defaultRole"),
            dimensions,
            cubes,
            document,
        };
        schema.validate()?;
        Ok(schema)
    }

    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        Self::parse(&std::fs::read_to_string(path)?)
    }

    pub fn to_xml(&self) -> String {
        self.document.to_xml()
    }

    pub fn document(&self) -> &XmlDocument {
        &self.document
    }

    pub fn cube(&self, name: &str) -> Option<&Cube> {
        self.cubes
            .iter()
            .find(|cube| cube.name.eq_ignore_ascii_case(name))
    }

    pub fn dimension(&self, name: &str) -> Option<&Dimension> {
        self.dimensions
            .iter()
            .find(|dimension| dimension.name.eq_ignore_ascii_case(name))
    }

    pub fn resolve_dimension<'a>(
        &'a self,
        cube: &'a Cube,
        name: &str,
    ) -> Option<(&'a Dimension, String)> {
        cube.dimensions
            .iter()
            .find_map(|dimension| match dimension {
                CubeDimension::Private(dimension) if dimension.name.eq_ignore_ascii_case(name) => {
                    Some((dimension, dimension.foreign_key.clone().unwrap_or_default()))
                }
                CubeDimension::Shared {
                    name: usage_name,
                    source,
                    foreign_key,
                } if usage_name.eq_ignore_ascii_case(name) => self
                    .dimension(source)
                    .map(|dimension| (dimension, foreign_key.clone())),
                _ => None,
            })
    }

    pub fn validate(&self) -> Result<()> {
        if self.cubes.is_empty() {
            return Err(Error::Schema(format!(
                "schema '{}' has no cubes",
                self.name
            )));
        }
        let mut cube_names = HashSet::new();
        for cube in &self.cubes {
            if !cube_names.insert(cube.name.to_lowercase()) {
                return Err(Error::Schema(format!("duplicate cube '{}'", cube.name)));
            }
            if cube.measures.is_empty() && cube.calculated_members.is_empty() {
                return Err(Error::Schema(format!(
                    "cube '{}' has no measures",
                    cube.name
                )));
            }
            for dimension in &cube.dimensions {
                if let CubeDimension::Shared { source, .. } = dimension {
                    if self.dimension(source).is_none() {
                        return Err(Error::Schema(format!(
                            "cube '{}' refers to missing shared dimension '{source}'",
                            cube.name
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}

impl Cube {
    fn from_xml(element: &XmlElement) -> Result<Self> {
        let fact = element
            .children()
            .find(|child| matches!(child.name.as_str(), "Table" | "Join" | "View"))
            .map(Relation::from_xml)
            .transpose()?
            .ok_or_else(|| {
                Error::Schema(format!(
                    "cube '{}' has no fact relation",
                    required(element, "name").unwrap_or("?")
                ))
            })?;
        let mut dimensions = Vec::new();
        for child in element.children() {
            match child.name.as_str() {
                "Dimension" => dimensions.push(CubeDimension::Private(Dimension::from_xml(child)?)),
                "DimensionUsage" => dimensions.push(CubeDimension::Shared {
                    name: required(child, "name")?.to_owned(),
                    source: required(child, "source")?.to_owned(),
                    foreign_key: child.attr("foreignKey").unwrap_or_default().to_owned(),
                }),
                _ => {}
            }
        }
        Ok(Self {
            name: required(element, "name")?.to_owned(),
            default_measure: attr(element, "defaultMeasure"),
            fact,
            dimensions,
            measures: element
                .children_named("Measure")
                .map(Measure::from_xml)
                .collect(),
            calculated_members: element
                .children_named("CalculatedMember")
                .map(CalculatedMember::from_xml)
                .collect(),
        })
    }

    pub fn measure(&self, name: &str) -> Option<&Measure> {
        self.measures
            .iter()
            .find(|measure| measure.name.eq_ignore_ascii_case(name))
    }
}

impl Dimension {
    fn from_xml(element: &XmlElement) -> Result<Self> {
        Ok(Self {
            name: required(element, "name")?.to_owned(),
            dimension_type: attr(element, "type"),
            foreign_key: attr(element, "foreignKey"),
            hierarchies: element
                .children_named("Hierarchy")
                .map(Hierarchy::from_xml)
                .collect::<Result<_>>()?,
        })
    }
}

impl Hierarchy {
    fn from_xml(element: &XmlElement) -> Result<Self> {
        Ok(Self {
            name: attr(element, "name"),
            has_all: bool_attr(element, "hasAll", false),
            all_member_name: attr(element, "allMemberName"),
            primary_key: attr(element, "primaryKey"),
            primary_key_table: attr(element, "primaryKeyTable"),
            default_member: attr(element, "defaultMember"),
            relation: element
                .children()
                .find(|child| matches!(child.name.as_str(), "Table" | "Join" | "View"))
                .map(Relation::from_xml)
                .transpose()?,
            levels: element
                .children_named("Level")
                .map(Level::from_xml)
                .collect(),
        })
    }

    pub fn display_name(&self, dimension: &str) -> String {
        self.name
            .clone()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| dimension.to_owned())
    }

    pub fn all_caption(&self, dimension: &str) -> String {
        self.all_member_name
            .clone()
            .unwrap_or_else(|| format!("All {dimension}s"))
    }
}

impl Relation {
    fn from_xml(element: &XmlElement) -> Result<Self> {
        match element.name.as_str() {
            "Table" => Ok(Self::Table(Table {
                name: required(element, "name")?.to_owned(),
                schema: attr(element, "schema"),
                alias: attr(element, "alias"),
            })),
            "Join" => {
                let relations = element
                    .children()
                    .filter(|child| matches!(child.name.as_str(), "Table" | "Join" | "View"))
                    .map(Relation::from_xml)
                    .collect::<Result<Vec<_>>>()?;
                if relations.len() != 2 {
                    return Err(Error::Schema("Join must contain two relations".into()));
                }
                let mut relations = relations.into_iter();
                Ok(Self::Join(Join {
                    left_key: required(element, "leftKey")?.to_owned(),
                    right_key: required(element, "rightKey")?.to_owned(),
                    left_alias: attr(element, "leftAlias"),
                    right_alias: attr(element, "rightAlias"),
                    left: Box::new(relations.next().unwrap()),
                    right: Box::new(relations.next().unwrap()),
                }))
            }
            "View" => Err(Error::Unsupported(
                "SQL View relations require a database dialect".into(),
            )),
            name => Err(Error::Schema(format!("unsupported relation {name}"))),
        }
    }

    pub fn tables(&self) -> Vec<&Table> {
        match self {
            Self::Table(table) => vec![table],
            Self::Join(join) => [join.left.tables(), join.right.tables()].concat(),
        }
    }
}

impl Level {
    fn from_xml(element: &XmlElement) -> Self {
        Self {
            name: element.attr("name").unwrap_or_default().to_owned(),
            table: attr(element, "table"),
            column: element.attr("column").unwrap_or_default().to_owned(),
            name_column: attr(element, "nameColumn"),
            ordinal_column: attr(element, "ordinalColumn"),
            caption_column: attr(element, "captionColumn"),
            value_type: attr(element, "type"),
            unique_members: bool_attr(element, "uniqueMembers", false),
            level_type: attr(element, "levelType"),
            hide_member_if: attr(element, "hideMemberIf"),
            parent_column: attr(element, "parentColumn"),
            properties: element
                .children_named("Property")
                .map(|property| Property {
                    name: property.attr("name").unwrap_or_default().to_owned(),
                    column: attr(property, "column"),
                    value_type: attr(property, "type"),
                })
                .collect(),
            name_expression: element
                .child("NameExpression")
                .map(MeasureExpression::from_xml),
            ordinal_expression: element
                .child("OrdinalExpression")
                .map(MeasureExpression::from_xml),
        }
    }
}

impl Measure {
    fn from_xml(element: &XmlElement) -> Self {
        Self {
            name: element.attr("name").unwrap_or_default().to_owned(),
            column: attr(element, "column"),
            aggregator: element.attr("aggregator").unwrap_or("sum").to_owned(),
            format_string: attr(element, "formatString"),
            visible: bool_attr(element, "visible", true),
            expression: element
                .child("MeasureExpression")
                .map(MeasureExpression::from_xml),
        }
    }
}

impl MeasureExpression {
    fn from_xml(element: &XmlElement) -> Self {
        Self {
            statements: element
                .children_named("SQL")
                .map(|sql| SqlExpression {
                    dialect: sql.attr("dialect").unwrap_or("generic").to_owned(),
                    sql: sql.text().trim().to_owned(),
                })
                .collect(),
        }
    }

    pub fn for_dialect(&self, dialect: &str) -> Option<&str> {
        self.statements
            .iter()
            .find(|statement| statement.dialect.eq_ignore_ascii_case(dialect))
            .or_else(|| {
                self.statements
                    .iter()
                    .find(|statement| statement.dialect == "generic")
            })
            .map(|statement| statement.sql.as_str())
    }
}

impl CalculatedMember {
    fn from_xml(element: &XmlElement) -> Self {
        Self {
            name: element.attr("name").unwrap_or_default().to_owned(),
            dimension: element.attr("dimension").unwrap_or("Measures").to_owned(),
            formula: element
                .child("Formula")
                .map(XmlElement::text)
                .unwrap_or_default()
                .trim()
                .to_owned(),
            format_string: attr(element, "formatString").or_else(|| {
                element
                    .children_named("CalculatedMemberProperty")
                    .find(|property| {
                        property
                            .attr("name")
                            .is_some_and(|name| name.eq_ignore_ascii_case("FORMAT_STRING"))
                    })
                    .and_then(|property| attr(property, "value"))
            }),
            caption: attr(element, "caption"),
            visible: bool_attr(element, "visible", true),
            solve_order: Self::solve_order_from_xml(element),
        }
    }

    /// Reads the `SOLVE_ORDER` property; members without one default to 0, as in Java.
    pub fn solve_order_from_xml(element: &XmlElement) -> i32 {
        element
            .children_named("CalculatedMemberProperty")
            .find(|property| {
                property
                    .attr("name")
                    .is_some_and(|name| name.eq_ignore_ascii_case("SOLVE_ORDER"))
            })
            .and_then(|property| {
                property
                    .attr("value")
                    .or_else(|| property.attr("expression"))
            })
            .and_then(|value| value.trim().parse::<f64>().ok())
            .map_or(0, |value| value as i32)
    }
}

fn required<'a>(element: &'a XmlElement, name: &str) -> Result<&'a str> {
    element.attr(name).ok_or_else(|| {
        Error::Schema(format!(
            "{} is missing required attribute {name}",
            element.name
        ))
    })
}

fn attr(element: &XmlElement, name: &str) -> Option<String> {
    element.attr(name).map(str::to_owned)
}

fn bool_attr(element: &XmlElement, name: &str, default: bool) -> bool {
    element
        .attr(name)
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace_file(name: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("demo")
            .join(name);
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn loads_foodmart_without_losing_aggregate_metadata() {
        let source = workspace_file("FoodMart.xml");
        let schema = Schema::parse(&source).unwrap();
        assert_eq!(schema.name, "FoodMart");
        assert!(schema.cube("sales").is_some());
        assert_eq!(
            schema
                .cube("Sales")
                .unwrap()
                .measure("Unit Sales")
                .unwrap()
                .column
                .as_deref(),
            Some("unit_sales")
        );
        assert!(!schema.document().root.descendants("AggName").is_empty());
        let output = schema.to_xml();
        let reparsed = Schema::parse(&output).unwrap();
        assert_eq!(reparsed.cubes.len(), schema.cubes.len());
        assert!(
            !reparsed
                .document()
                .root
                .descendants("AggForeignKey")
                .is_empty()
        );
    }

    #[test]
    fn loads_steelwheels_with_private_dimensions() {
        let schema = Schema::parse(&workspace_file("SteelWheels.xml")).unwrap();
        let cube = schema.cube("SteelWheelsSales").unwrap();
        assert_eq!(cube.measures.len(), 2);
        assert_eq!(cube.dimensions.len(), 5);
        assert_eq!(schema.cubes.len(), 1);
    }
}
