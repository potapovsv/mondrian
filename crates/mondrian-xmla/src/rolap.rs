use crate::{
    Column, ColumnType, DiscoverRequest, ExecuteCommand, ExecuteRequest, ExecuteResult,
    MddatasetResult, RequestContext, Row, Rowset, XmlaEngine,
};
use mondrian::{ConnectionConfig, Error, Member as OlapMember, QueryResult, Result, ScalarValue};
use mondrian_rolap::Connection;
use mondrian_schema::{Cube, CubeDimension, Dimension, Hierarchy, Level, Schema};
use std::cmp::Ordering;
use std::collections::BTreeMap;

pub struct RolapEngine {
    connection: Connection,
}

impl RolapEngine {
    pub async fn connect(config: ConnectionConfig) -> Result<Self> {
        Connection::connect(config).await.map(Self::new)
    }

    pub fn new(connection: Connection) -> Self {
        Self { connection }
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn schema(&self) -> &Schema {
        self.connection.schema()
    }

    async fn discover_members(&self, request: DiscoverRequest) -> Result<Rowset> {
        let selection = validate_member_restrictions(&request)?;
        let cube = self.schema().cube(&selection.cube_name).ok_or_else(|| {
            Error::Validation(format!("cube '{}' not found", selection.cube_name))
        })?;
        let dimensions = cube_dimensions(self.schema(), cube)
            .into_iter()
            .filter(|dimension| {
                selection.dimension.as_ref().is_none_or(|name| {
                    dimension.name.eq_ignore_ascii_case(name)
                        || dimension.dimension.name.eq_ignore_ascii_case(name)
                })
            })
            .collect::<Vec<_>>();
        if dimensions.is_empty() {
            return Err(Error::Validation(format!(
                "dimension {:?} not found in cube '{}'",
                selection.dimension, cube.name
            )));
        }

        let mut rowset = empty_members_rowset();
        let mut hierarchy_matched = selection.hierarchy.is_none();
        let mut level_matched = selection.level.is_none();
        for cube_dimension in dimensions {
            for hierarchy in &cube_dimension.dimension.hierarchies {
                let hierarchy_name = hierarchy.display_name(&cube_dimension.dimension.name);
                let hierarchy_unique_name =
                    hierarchy_unique_name(cube_dimension.name, cube_dimension.dimension, hierarchy);
                if let Some(expected) = &selection.hierarchy_unique {
                    if !hierarchy_unique_name.eq_ignore_ascii_case(expected)
                        && !selection
                            .hierarchy
                            .as_ref()
                            .is_some_and(|name| hierarchy_name.eq_ignore_ascii_case(name))
                    {
                        continue;
                    }
                }
                hierarchy_matched = true;
                if let Some(expected) = &selection.level_unique {
                    let matches = if selection.level.as_deref() == Some("(All)") {
                        hierarchy.has_all
                            && format!("{hierarchy_unique_name}.[(All)]")
                                .eq_ignore_ascii_case(expected)
                    } else {
                        hierarchy.levels.iter().any(|level| {
                            level_unique_name(&hierarchy_unique_name, level)
                                .eq_ignore_ascii_case(expected)
                        })
                    };
                    if !matches {
                        continue;
                    }
                }
                level_matched = true;
                let members = self
                    .connection
                    .members(
                        &cube.name,
                        cube_dimension.name,
                        Some(&hierarchy_name),
                        selection.level.as_deref(),
                    )
                    .await?;
                append_members(
                    &mut rowset,
                    self.schema(),
                    cube,
                    &cube_dimension,
                    hierarchy,
                    &members,
                )?;
            }
        }
        if !hierarchy_matched {
            return Err(Error::Validation(format!(
                "hierarchy {:?} not found",
                selection.hierarchy_unique
            )));
        }
        if !level_matched {
            return Err(Error::Validation(format!(
                "level {:?} not found",
                selection.level_unique
            )));
        }
        sort_rows(&mut rowset);
        assign_member_ordinals(&mut rowset);
        Ok(apply_restrictions(rowset, &request.restrictions))
    }
}

#[async_trait::async_trait]
impl XmlaEngine for RolapEngine {
    async fn discover(&self, request: DiscoverRequest) -> Result<Rowset> {
        validate_context(&request.context)?;
        validate_catalog(self.schema(), &request.properties)?;
        if request
            .request_type
            .eq_ignore_ascii_case("MDSCHEMA_MEMBERS")
        {
            self.discover_members(request).await
        } else {
            discover_schema(self.schema(), &request)
        }
    }

    async fn execute(&self, request: ExecuteRequest) -> Result<ExecuteResult> {
        validate_context(&request.context)?;
        validate_catalog(self.schema(), &request.properties)?;
        let tabular = request
            .properties
            .get("Format")
            .is_some_and(|format| format.eq_ignore_ascii_case("Tabular"));
        match request.command {
            ExecuteCommand::Statement(statement) => {
                if statement.trim().is_empty() {
                    return Err(Error::Validation("MDX statement must not be empty".into()));
                }
                let query = mondrian_mdx::parse_query(&statement)?;
                let cube_name = query.cube.last().map(ToString::to_string);
                let cell_properties = query
                    .cell_properties
                    .iter()
                    .map(ToString::to_string)
                    .collect();
                let result = self.connection.execute_query(&query).await?;
                if tabular {
                    query_result_to_tabular(&result).map(ExecuteResult::Rowset)
                } else {
                    Ok(ExecuteResult::Mddataset(MddatasetResult {
                        result,
                        cube_name,
                        cell_properties,
                    }))
                }
            }
            ExecuteCommand::Cancel => Err(Error::Unsupported(
                "XML/A Cancel requires statement handles, which are not exposed by this server"
                    .into(),
            )),
            ExecuteCommand::Alter(_) => Err(Error::Unsupported(
                "XML/A Alter is not supported by the read-only ROLAP server".into(),
            )),
        }
    }
}

fn validate_context(context: &RequestContext) -> Result<()> {
    if context.username.is_some() || context.password.is_some() {
        return Err(Error::Unsupported(
            "SOAP credentials were supplied, but this engine cannot validate them".into(),
        ));
    }
    Ok(())
}

fn validate_catalog(schema: &Schema, properties: &crate::PropertyList) -> Result<()> {
    if let Some(catalog) = properties.catalog() {
        if !catalog.is_empty() && catalog != schema.name {
            return Err(Error::Validation(format!(
                "catalog '{catalog}' is not available; configured catalog is '{}'",
                schema.name
            )));
        }
    }
    Ok(())
}

fn discover_schema(schema: &Schema, request: &DiscoverRequest) -> Result<Rowset> {
    let request_type = request.request_type.to_ascii_uppercase();
    let mut rowset = match request_type.as_str() {
        "DISCOVER_DATASOURCES" => discover_datasources(schema),
        "DBSCHEMA_CATALOGS" => discover_catalogs(schema),
        "MDSCHEMA_CUBES" | "DBSCHEMA_CUBES" => discover_cubes(schema),
        "MDSCHEMA_DIMENSIONS" => discover_dimensions(schema),
        "MDSCHEMA_HIERARCHIES" => discover_hierarchies(schema),
        "MDSCHEMA_LEVELS" => discover_levels(schema),
        "MDSCHEMA_MEASURES" => discover_measures(schema),
        "MDSCHEMA_PROPERTIES" => discover_properties(schema),
        "MDSCHEMA_FUNCTIONS" => discover_functions(),
        _ => {
            return Err(Error::Unsupported(format!(
                "unsupported XML/A Discover request type '{}'",
                request.request_type
            )));
        }
    };
    sort_rows(&mut rowset);
    let mut restrictions = request.restrictions.clone();
    if request_type == "MDSCHEMA_PROPERTIES" {
        restrictions
            .entry("PROPERTY_TYPE".into())
            .or_insert_with(|| vec!["1".into()]);
    }
    Ok(apply_restrictions(rowset, &restrictions))
}

struct MemberSelection {
    cube_name: String,
    dimension: Option<String>,
    hierarchy: Option<String>,
    hierarchy_unique: Option<String>,
    level: Option<String>,
    level_unique: Option<String>,
}

fn validate_member_restrictions(request: &DiscoverRequest) -> Result<MemberSelection> {
    const ALLOWED: &[&str] = &[
        "CATALOG_NAME",
        "SCHEMA_NAME",
        "CUBE_NAME",
        "DIMENSION_UNIQUE_NAME",
        "HIERARCHY_UNIQUE_NAME",
        "LEVEL_UNIQUE_NAME",
        "LEVEL_NUMBER",
        "MEMBER_NAME",
        "MEMBER_UNIQUE_NAME",
        "MEMBER_CAPTION",
        "MEMBER_TYPE",
        "PARENT_UNIQUE_NAME",
    ];
    for name in request.restrictions.keys() {
        if name == "TREE_OP" {
            return Err(Error::Unsupported(
                "MDSCHEMA_MEMBERS TREE_OP is not supported; omit it to request the explicit member set".into(),
            ));
        }
        if !ALLOWED.contains(&name.as_str()) {
            return Err(Error::Unsupported(format!(
                "unsupported MDSCHEMA_MEMBERS restriction '{name}'"
            )));
        }
    }
    let cube_name = single_member_selector(request, "CUBE_NAME")?.ok_or_else(|| {
        Error::Validation("MDSCHEMA_MEMBERS requires one CUBE_NAME restriction".into())
    })?;
    let dimension_unique = single_member_selector(request, "DIMENSION_UNIQUE_NAME")?;
    let hierarchy_unique = single_member_selector(request, "HIERARCHY_UNIQUE_NAME")?;
    let level_unique = single_member_selector(request, "LEVEL_UNIQUE_NAME")?;
    let dimension = match &dimension_unique {
        Some(value) => {
            let segments = parse_unique_name(value)?;
            if segments.len() != 1 {
                return Err(Error::Validation(format!(
                    "invalid DIMENSION_UNIQUE_NAME '{value}'"
                )));
            }
            Some(segments[0].clone())
        }
        None => hierarchy_unique
            .as_deref()
            .or(level_unique.as_deref())
            .map(parse_unique_name)
            .transpose()?
            .and_then(|segments| segments.first().cloned()),
    };
    if let (Some(dimension), Some(source)) = (
        &dimension,
        hierarchy_unique.as_deref().or(level_unique.as_deref()),
    ) {
        let segments = parse_unique_name(source)?;
        if segments
            .first()
            .is_some_and(|name| !name.eq_ignore_ascii_case(dimension))
        {
            return Err(Error::Validation(
                "dimension and hierarchy/level restrictions refer to different dimensions".into(),
            ));
        }
    }
    let hierarchy = hierarchy_unique
        .as_deref()
        .map(parse_unique_name)
        .transpose()?
        .and_then(|segments| segments.last().cloned());
    let level = match &level_unique {
        Some(value) => {
            let segments = parse_unique_name(value)?;
            if segments.len() < 2 {
                return Err(Error::Validation(format!(
                    "invalid LEVEL_UNIQUE_NAME '{value}'"
                )));
            }
            segments.last().cloned()
        }
        None => None,
    };
    Ok(MemberSelection {
        cube_name,
        dimension,
        hierarchy,
        hierarchy_unique,
        level,
        level_unique,
    })
}

fn single_member_selector(request: &DiscoverRequest, name: &str) -> Result<Option<String>> {
    let Some(values) = request.restrictions.get(name) else {
        return Ok(None);
    };
    if values.len() != 1 || values[0].is_empty() {
        return Err(Error::Validation(format!(
            "MDSCHEMA_MEMBERS requires exactly one non-empty {name} value"
        )));
    }
    Ok(Some(values[0].clone()))
}

fn empty_members_rowset() -> Rowset {
    Rowset::new(vec![
        Column::new("CATALOG_NAME", ColumnType::String).nullable(true),
        Column::new("SCHEMA_NAME", ColumnType::String).nullable(true),
        Column::new("CUBE_NAME", ColumnType::String),
        Column::new("DIMENSION_UNIQUE_NAME", ColumnType::String),
        Column::new("HIERARCHY_UNIQUE_NAME", ColumnType::String),
        Column::new("LEVEL_UNIQUE_NAME", ColumnType::String),
        Column::new("LEVEL_NUMBER", ColumnType::UnsignedInteger),
        Column::new("MEMBER_ORDINAL", ColumnType::UnsignedInteger),
        Column::new("MEMBER_NAME", ColumnType::String),
        Column::new("MEMBER_UNIQUE_NAME", ColumnType::String),
        Column::new("MEMBER_TYPE", ColumnType::Integer),
        Column::new("MEMBER_GUID", ColumnType::Uuid).nullable(true),
        Column::new("MEMBER_CAPTION", ColumnType::String),
        Column::new("CHILDREN_CARDINALITY", ColumnType::UnsignedInteger).nullable(true),
        Column::new("PARENT_LEVEL", ColumnType::UnsignedInteger),
        Column::new("PARENT_UNIQUE_NAME", ColumnType::String).nullable(true),
        Column::new("PARENT_COUNT", ColumnType::UnsignedInteger),
        Column::new("TREE_OP_", ColumnType::Integer).nullable(true),
        Column::new("DEPTH", ColumnType::UnsignedInteger).nullable(true),
    ])
}

fn append_members(
    rowset: &mut Rowset,
    schema: &Schema,
    cube: &Cube,
    cube_dimension: &CubeDimensionRef<'_>,
    hierarchy: &Hierarchy,
    members: &[OlapMember],
) -> Result<()> {
    let hierarchy_unique_name =
        hierarchy_unique_name(cube_dimension.name, cube_dimension.dimension, hierarchy);
    for member in members {
        let is_all = member.level.eq_ignore_ascii_case("(All)");
        let level_index = if is_all {
            None
        } else {
            Some(
                hierarchy
                    .levels
                    .iter()
                    .position(|level| level.name.eq_ignore_ascii_case(&member.level))
                    .ok_or_else(|| {
                        Error::Schema(format!(
                            "member '{}' refers to unknown level '{}'",
                            member.unique_name, member.level
                        ))
                    })?,
            )
        };
        let level_number = level_index.map_or(0, |index| index + usize::from(hierarchy.has_all));
        let level_unique_name = if is_all {
            format!("{hierarchy_unique_name}.[(All)]")
        } else {
            level_unique_name(
                &hierarchy_unique_name,
                &hierarchy.levels[level_index.unwrap()],
            )
        };
        let mut row = metadata_row(schema, &cube.name);
        row.insert(
            "DIMENSION_UNIQUE_NAME",
            quote_identifier(cube_dimension.name),
        );
        row.insert("HIERARCHY_UNIQUE_NAME", hierarchy_unique_name.clone());
        row.insert("LEVEL_UNIQUE_NAME", level_unique_name);
        row.insert("LEVEL_NUMBER", ScalarValue::Integer(level_number as i64));
        row.insert("MEMBER_ORDINAL", ScalarValue::Integer(0));
        row.insert(
            "MEMBER_NAME",
            parse_unique_name(&member.unique_name)
                .ok()
                .and_then(|segments| segments.last().cloned())
                .unwrap_or_else(|| member.caption.clone()),
        );
        row.insert("MEMBER_UNIQUE_NAME", member.unique_name.clone());
        row.insert(
            "MEMBER_TYPE",
            ScalarValue::Integer(if is_all { 2 } else { 1 }),
        );
        row.insert("MEMBER_CAPTION", member.caption.clone());
        if level_index.is_some_and(|index| index + 1 == hierarchy.levels.len()) {
            row.insert("CHILDREN_CARDINALITY", ScalarValue::Integer(0));
        }
        row.insert(
            "PARENT_LEVEL",
            ScalarValue::Integer(level_number.saturating_sub(1) as i64),
        );
        if let Some(parent) = member_parent_unique(
            member,
            &hierarchy_unique_name,
            hierarchy,
            level_number,
            &cube_dimension.dimension.name,
        ) {
            row.insert("PARENT_UNIQUE_NAME", parent);
        }
        row.insert(
            "PARENT_COUNT",
            ScalarValue::Integer(if level_number == 0 { 0 } else { 1 }),
        );
        row.insert("DEPTH", ScalarValue::Integer(level_number as i64));
        rowset.push(row);
    }
    Ok(())
}

fn member_parent_unique(
    member: &OlapMember,
    hierarchy_unique_name: &str,
    hierarchy: &Hierarchy,
    level_number: usize,
    dimension_name: &str,
) -> Option<String> {
    if level_number == 0 {
        return None;
    }
    if level_number == 1 && hierarchy.has_all {
        return Some(format!(
            "{}.{}",
            hierarchy_unique_name,
            quote_identifier(&hierarchy.all_caption(dimension_name))
        ));
    }
    let mut segments = parse_unique_name(&member.unique_name).ok()?;
    if segments.len() <= 1 {
        return None;
    }
    segments.pop();
    Some(
        segments
            .iter()
            .map(|segment| quote_identifier(segment))
            .collect::<Vec<_>>()
            .join("."),
    )
}

fn assign_member_ordinals(rowset: &mut Rowset) {
    for (ordinal, row) in rowset.rows.iter_mut().enumerate() {
        row.insert("MEMBER_ORDINAL", ScalarValue::Integer(ordinal as i64));
    }
}

fn parse_unique_name(value: &str) -> Result<Vec<String>> {
    let value = value.trim();
    if value.is_empty() {
        return Err(Error::Validation("empty MDX unique name".into()));
    }
    if !value.starts_with('[') {
        return Ok(value.split('.').map(str::to_owned).collect());
    }
    let mut segments = Vec::new();
    let mut chars = value.chars().peekable();
    while chars.peek().is_some() {
        if chars.next() != Some('[') {
            return Err(Error::Validation(format!(
                "invalid MDX unique name '{value}'"
            )));
        }
        let mut segment = String::new();
        let mut closed = false;
        while let Some(character) = chars.next() {
            if character == ']' {
                if chars.peek() == Some(&']') {
                    chars.next();
                    segment.push(']');
                } else {
                    closed = true;
                    break;
                }
            } else {
                segment.push(character);
            }
        }
        if !closed {
            return Err(Error::Validation(format!(
                "invalid MDX unique name '{value}'"
            )));
        }
        segments.push(segment);
        match chars.next() {
            Some('.') if chars.peek().is_some() => {}
            None => break,
            _ => {
                return Err(Error::Validation(format!(
                    "invalid MDX unique name '{value}'"
                )));
            }
        }
    }
    Ok(segments)
}

fn discover_datasources(schema: &Schema) -> Rowset {
    let mut rowset = Rowset::new(vec![
        Column::new("DataSourceName", ColumnType::String),
        Column::new("DataSourceDescription", ColumnType::String).nullable(true),
        Column::new("URL", ColumnType::String).nullable(true),
        Column::new("DataSourceInfo", ColumnType::String),
        Column::new("ProviderName", ColumnType::String),
        Column::new("ProviderType", ColumnType::String).repeated(true),
        Column::new("AuthenticationMode", ColumnType::String),
    ]);
    let mut row = Row::default();
    row.insert("DataSourceName", schema.name.clone());
    if let Some(description) = &schema.description {
        row.insert("DataSourceDescription", description.clone());
    }
    row.insert(
        "DataSourceInfo",
        format!("Provider=Mondrian;Data Source={}", schema.name),
    );
    row.insert(
        "ProviderName",
        "Mondrian XML for Analysis Provider".to_owned(),
    );
    row.insert_values("ProviderType", ["MDP", "TDP"].into_iter().map(string_value));
    row.insert("AuthenticationMode", "Unauthenticated".to_owned());
    rowset.push(row);
    rowset
}

fn discover_catalogs(schema: &Schema) -> Rowset {
    let mut rowset = Rowset::new(vec![
        Column::new("CATALOG_NAME", ColumnType::String),
        Column::new("DESCRIPTION", ColumnType::String),
        Column::new("ROLES", ColumnType::String),
        Column::new("DATE_MODIFIED", ColumnType::DateTime).nullable(true),
    ]);
    let mut row = Row::default();
    row.insert("CATALOG_NAME", schema.name.clone());
    row.insert(
        "DESCRIPTION",
        schema
            .description
            .clone()
            .unwrap_or_else(|| "No description available".into()),
    );
    row.insert("ROLES", schema.default_role.clone().unwrap_or_default());
    rowset.push(row);
    rowset
}

fn discover_cubes(schema: &Schema) -> Rowset {
    let mut rowset = Rowset::new(vec![
        Column::new("CATALOG_NAME", ColumnType::String),
        Column::new("SCHEMA_NAME", ColumnType::String).nullable(true),
        Column::new("CUBE_NAME", ColumnType::String),
        Column::new("CUBE_TYPE", ColumnType::String),
        Column::new("DESCRIPTION", ColumnType::String).nullable(true),
        Column::new("IS_DRILLTHROUGH_ENABLED", ColumnType::Boolean),
        Column::new("IS_LINKABLE", ColumnType::Boolean),
        Column::new("IS_WRITE_ENABLED", ColumnType::Boolean),
        Column::new("IS_SQL_ENABLED", ColumnType::Boolean),
        Column::new("CUBE_CAPTION", ColumnType::String),
        Column::new("BASE_CUBE_NAME", ColumnType::String).nullable(true),
        Column::new("CUBE_SOURCE", ColumnType::UnsignedInteger),
    ]);
    for cube in &schema.cubes {
        let mut row = Row::default();
        row.insert("CATALOG_NAME", schema.name.clone());
        row.insert("CUBE_NAME", cube.name.clone());
        row.insert("CUBE_TYPE", "CUBE".to_owned());
        row.insert("IS_DRILLTHROUGH_ENABLED", ScalarValue::Boolean(false));
        row.insert("IS_LINKABLE", ScalarValue::Boolean(false));
        row.insert("IS_WRITE_ENABLED", ScalarValue::Boolean(false));
        row.insert("IS_SQL_ENABLED", ScalarValue::Boolean(false));
        row.insert("CUBE_CAPTION", cube.name.clone());
        row.insert("CUBE_SOURCE", ScalarValue::Integer(1));
        rowset.push(row);
    }
    rowset
}

struct CubeDimensionRef<'a> {
    dimension: &'a Dimension,
    name: &'a str,
    shared: bool,
}

fn cube_dimensions<'a>(schema: &'a Schema, cube: &'a Cube) -> Vec<CubeDimensionRef<'a>> {
    cube.dimensions
        .iter()
        .filter_map(|cube_dimension| match cube_dimension {
            CubeDimension::Private(dimension) => Some(CubeDimensionRef {
                dimension,
                name: &dimension.name,
                shared: false,
            }),
            CubeDimension::Shared { name, source, .. } => {
                schema.dimension(source).map(|dimension| CubeDimensionRef {
                    dimension,
                    name,
                    shared: true,
                })
            }
        })
        .collect()
}

fn discover_dimensions(schema: &Schema) -> Rowset {
    let mut rowset = Rowset::new(vec![
        Column::new("CATALOG_NAME", ColumnType::String).nullable(true),
        Column::new("SCHEMA_NAME", ColumnType::String).nullable(true),
        Column::new("CUBE_NAME", ColumnType::String),
        Column::new("DIMENSION_NAME", ColumnType::String),
        Column::new("DIMENSION_UNIQUE_NAME", ColumnType::String),
        Column::new("DIMENSION_GUID", ColumnType::Uuid).nullable(true),
        Column::new("DIMENSION_CAPTION", ColumnType::String),
        Column::new("DIMENSION_ORDINAL", ColumnType::UnsignedInteger),
        Column::new("DIMENSION_TYPE", ColumnType::Short),
        Column::new("DIMENSION_CARDINALITY", ColumnType::UnsignedInteger).nullable(true),
        Column::new("DEFAULT_HIERARCHY", ColumnType::String).nullable(true),
        Column::new("DESCRIPTION", ColumnType::String).nullable(true),
        Column::new("IS_VIRTUAL", ColumnType::Boolean),
        Column::new("IS_READWRITE", ColumnType::Boolean),
        Column::new("DIMENSION_UNIQUE_SETTINGS", ColumnType::Integer),
        Column::new("DIMENSION_IS_VISIBLE", ColumnType::Boolean),
    ]);
    for cube in &schema.cubes {
        for (ordinal, cube_dimension) in cube_dimensions(schema, cube).iter().enumerate() {
            let dimension = cube_dimension.dimension;
            let unique_name = quote_identifier(cube_dimension.name);
            let mut row = metadata_row(schema, &cube.name);
            row.insert("DIMENSION_NAME", cube_dimension.name.to_owned());
            row.insert("DIMENSION_UNIQUE_NAME", unique_name.clone());
            row.insert("DIMENSION_CAPTION", cube_dimension.name.to_owned());
            row.insert("DIMENSION_ORDINAL", ScalarValue::Integer(ordinal as i64));
            row.insert(
                "DIMENSION_TYPE",
                ScalarValue::Integer(dimension_type(dimension)),
            );
            if let Some(hierarchy) = dimension.hierarchies.first() {
                row.insert(
                    "DEFAULT_HIERARCHY",
                    hierarchy_unique_name(cube_dimension.name, dimension, hierarchy),
                );
            }
            row.insert(
                "DESCRIPTION",
                format!("{} Cube - {} Dimension", cube.name, cube_dimension.name),
            );
            row.insert("IS_VIRTUAL", ScalarValue::Boolean(false));
            row.insert("IS_READWRITE", ScalarValue::Boolean(false));
            row.insert("DIMENSION_UNIQUE_SETTINGS", ScalarValue::Integer(0));
            row.insert("DIMENSION_IS_VISIBLE", ScalarValue::Boolean(true));
            rowset.push(row);
        }
    }
    rowset
}

fn discover_hierarchies(schema: &Schema) -> Rowset {
    let mut rowset = Rowset::new(vec![
        Column::new("CATALOG_NAME", ColumnType::String).nullable(true),
        Column::new("SCHEMA_NAME", ColumnType::String).nullable(true),
        Column::new("CUBE_NAME", ColumnType::String),
        Column::new("DIMENSION_UNIQUE_NAME", ColumnType::String),
        Column::new("HIERARCHY_NAME", ColumnType::String),
        Column::new("HIERARCHY_UNIQUE_NAME", ColumnType::String),
        Column::new("HIERARCHY_GUID", ColumnType::Uuid).nullable(true),
        Column::new("HIERARCHY_CAPTION", ColumnType::String),
        Column::new("DIMENSION_TYPE", ColumnType::Short),
        Column::new("HIERARCHY_CARDINALITY", ColumnType::UnsignedInteger).nullable(true),
        Column::new("DEFAULT_MEMBER", ColumnType::String).nullable(true),
        Column::new("ALL_MEMBER", ColumnType::String).nullable(true),
        Column::new("DESCRIPTION", ColumnType::String).nullable(true),
        Column::new("STRUCTURE", ColumnType::Short),
        Column::new("IS_VIRTUAL", ColumnType::Boolean),
        Column::new("IS_READWRITE", ColumnType::Boolean),
        Column::new("DIMENSION_UNIQUE_SETTINGS", ColumnType::Integer),
        Column::new("DIMENSION_IS_VISIBLE", ColumnType::Boolean),
        Column::new("HIERARCHY_IS_VISIBLE", ColumnType::Boolean),
        Column::new("HIERARCHY_ORIGIN", ColumnType::UnsignedShort).nullable(true),
        Column::new("CUBE_SOURCE", ColumnType::UnsignedShort).nullable(true),
        Column::new("HIERARCHY_VISIBILITY", ColumnType::UnsignedShort).nullable(true),
        Column::new("HIERARCHY_ORDINAL", ColumnType::UnsignedInteger),
        Column::new("DIMENSION_IS_SHARED", ColumnType::Boolean),
        Column::new("PARENT_CHILD", ColumnType::Boolean).nullable(true),
    ]);
    for cube in &schema.cubes {
        let mut ordinal = 0usize;
        for cube_dimension in cube_dimensions(schema, cube) {
            let dimension = cube_dimension.dimension;
            for hierarchy in &dimension.hierarchies {
                let name = hierarchy.display_name(&dimension.name);
                let unique_name = hierarchy_unique_name(cube_dimension.name, dimension, hierarchy);
                let mut row = metadata_row(schema, &cube.name);
                row.insert(
                    "DIMENSION_UNIQUE_NAME",
                    quote_identifier(cube_dimension.name),
                );
                row.insert("HIERARCHY_NAME", name.clone());
                row.insert("HIERARCHY_UNIQUE_NAME", unique_name.clone());
                row.insert("HIERARCHY_CAPTION", name.clone());
                row.insert(
                    "DIMENSION_TYPE",
                    ScalarValue::Integer(dimension_type(dimension)),
                );
                if let Some(default_member) = &hierarchy.default_member {
                    row.insert(
                        "DEFAULT_MEMBER",
                        configured_member_name(&unique_name, default_member),
                    );
                }
                if hierarchy.has_all {
                    row.insert(
                        "ALL_MEMBER",
                        format!(
                            "{}.{}",
                            unique_name,
                            quote_identifier(&hierarchy.all_caption(&dimension.name))
                        ),
                    );
                }
                row.insert(
                    "DESCRIPTION",
                    format!("{} Cube - {} Hierarchy", cube.name, name),
                );
                row.insert("STRUCTURE", ScalarValue::Integer(0));
                row.insert("IS_VIRTUAL", ScalarValue::Boolean(false));
                row.insert("IS_READWRITE", ScalarValue::Boolean(false));
                row.insert("DIMENSION_UNIQUE_SETTINGS", ScalarValue::Integer(0));
                row.insert("DIMENSION_IS_VISIBLE", ScalarValue::Boolean(true));
                row.insert("HIERARCHY_IS_VISIBLE", ScalarValue::Boolean(true));
                row.insert("HIERARCHY_ORIGIN", ScalarValue::Integer(1));
                row.insert("CUBE_SOURCE", ScalarValue::Integer(1));
                row.insert("HIERARCHY_VISIBILITY", ScalarValue::Integer(1));
                row.insert("HIERARCHY_ORDINAL", ScalarValue::Integer(ordinal as i64));
                row.insert(
                    "DIMENSION_IS_SHARED",
                    ScalarValue::Boolean(cube_dimension.shared),
                );
                row.insert("PARENT_CHILD", ScalarValue::Boolean(false));
                rowset.push(row);
                ordinal += 1;
            }
        }
    }
    rowset
}

fn discover_levels(schema: &Schema) -> Rowset {
    let mut rowset = Rowset::new(vec![
        Column::new("CATALOG_NAME", ColumnType::String).nullable(true),
        Column::new("SCHEMA_NAME", ColumnType::String).nullable(true),
        Column::new("CUBE_NAME", ColumnType::String),
        Column::new("DIMENSION_UNIQUE_NAME", ColumnType::String),
        Column::new("HIERARCHY_UNIQUE_NAME", ColumnType::String),
        Column::new("LEVEL_NAME", ColumnType::String),
        Column::new("LEVEL_UNIQUE_NAME", ColumnType::String),
        Column::new("LEVEL_GUID", ColumnType::Uuid).nullable(true),
        Column::new("LEVEL_CAPTION", ColumnType::String),
        Column::new("LEVEL_NUMBER", ColumnType::UnsignedInteger),
        Column::new("LEVEL_CARDINALITY", ColumnType::UnsignedInteger).nullable(true),
        Column::new("LEVEL_TYPE", ColumnType::Integer),
        Column::new("CUSTOM_ROLLUP_SETTINGS", ColumnType::Integer),
        Column::new("LEVEL_UNIQUE_SETTINGS", ColumnType::Integer),
        Column::new("LEVEL_IS_VISIBLE", ColumnType::Boolean),
        Column::new("DESCRIPTION", ColumnType::String).nullable(true),
        Column::new("LEVEL_ORIGIN", ColumnType::UnsignedShort).nullable(true),
        Column::new("CUBE_SOURCE", ColumnType::UnsignedShort).nullable(true),
        Column::new("LEVEL_VISIBILITY", ColumnType::UnsignedShort).nullable(true),
    ]);
    for cube in &schema.cubes {
        for cube_dimension in cube_dimensions(schema, cube) {
            let dimension = cube_dimension.dimension;
            for hierarchy in &dimension.hierarchies {
                let hierarchy_name = hierarchy.display_name(&dimension.name);
                let hierarchy_unique_name =
                    hierarchy_unique_name(cube_dimension.name, dimension, hierarchy);
                if hierarchy.has_all {
                    let mut row = metadata_row(schema, &cube.name);
                    row.insert(
                        "DIMENSION_UNIQUE_NAME",
                        quote_identifier(cube_dimension.name),
                    );
                    row.insert("HIERARCHY_UNIQUE_NAME", hierarchy_unique_name.clone());
                    row.insert("LEVEL_NAME", "(All)".to_owned());
                    row.insert(
                        "LEVEL_UNIQUE_NAME",
                        format!("{}.[(All)]", hierarchy_unique_name),
                    );
                    row.insert("LEVEL_CAPTION", "(All)".to_owned());
                    row.insert("LEVEL_NUMBER", ScalarValue::Integer(0));
                    row.insert("LEVEL_CARDINALITY", ScalarValue::Integer(1));
                    row.insert("LEVEL_TYPE", ScalarValue::Integer(1));
                    row.insert("CUSTOM_ROLLUP_SETTINGS", ScalarValue::Integer(0));
                    row.insert("LEVEL_UNIQUE_SETTINGS", ScalarValue::Integer(3));
                    row.insert("LEVEL_IS_VISIBLE", ScalarValue::Boolean(true));
                    row.insert(
                        "DESCRIPTION",
                        format!(
                            "{} Cube - {} Hierarchy - (All) Level",
                            cube.name, hierarchy_name
                        ),
                    );
                    row.insert("LEVEL_ORIGIN", ScalarValue::Integer(0));
                    row.insert("CUBE_SOURCE", ScalarValue::Integer(1));
                    row.insert("LEVEL_VISIBILITY", ScalarValue::Integer(1));
                    rowset.push(row);
                }
                for (level_index, level) in hierarchy.levels.iter().enumerate() {
                    let mut row = metadata_row(schema, &cube.name);
                    row.insert(
                        "DIMENSION_UNIQUE_NAME",
                        quote_identifier(cube_dimension.name),
                    );
                    row.insert("HIERARCHY_UNIQUE_NAME", hierarchy_unique_name.clone());
                    row.insert("LEVEL_NAME", level.name.clone());
                    row.insert(
                        "LEVEL_UNIQUE_NAME",
                        level_unique_name(&hierarchy_unique_name, level),
                    );
                    row.insert("LEVEL_CAPTION", level.name.clone());
                    let level_number = if hierarchy.has_all {
                        level_index + 1
                    } else {
                        level_index
                    };
                    row.insert("LEVEL_NUMBER", ScalarValue::Integer(level_number as i64));
                    row.insert("LEVEL_TYPE", ScalarValue::Integer(level_type(level)));
                    row.insert("CUSTOM_ROLLUP_SETTINGS", ScalarValue::Integer(0));
                    row.insert(
                        "LEVEL_UNIQUE_SETTINGS",
                        ScalarValue::Integer(i64::from(level.unique_members)),
                    );
                    row.insert("LEVEL_IS_VISIBLE", ScalarValue::Boolean(true));
                    row.insert(
                        "DESCRIPTION",
                        format!(
                            "{} Cube - {} Hierarchy - {} Level",
                            cube.name, hierarchy_name, level.name
                        ),
                    );
                    row.insert("LEVEL_ORIGIN", ScalarValue::Integer(0));
                    row.insert("CUBE_SOURCE", ScalarValue::Integer(1));
                    row.insert("LEVEL_VISIBILITY", ScalarValue::Integer(1));
                    rowset.push(row);
                }
            }
        }
    }
    rowset
}

fn discover_measures(schema: &Schema) -> Rowset {
    let mut rowset = Rowset::new(vec![
        Column::new("CATALOG_NAME", ColumnType::String).nullable(true),
        Column::new("SCHEMA_NAME", ColumnType::String).nullable(true),
        Column::new("CUBE_NAME", ColumnType::String),
        Column::new("MEASURE_NAME", ColumnType::String),
        Column::new("MEASURE_UNIQUE_NAME", ColumnType::String),
        Column::new("MEASURE_CAPTION", ColumnType::String),
        Column::new("MEASURE_GUID", ColumnType::Uuid).nullable(true),
        Column::new("MEASURE_AGGREGATOR", ColumnType::Integer),
        Column::new("DATA_TYPE", ColumnType::UnsignedShort),
        Column::new("EXPRESSION", ColumnType::String).nullable(true),
        Column::new("MEASURE_IS_VISIBLE", ColumnType::Boolean),
        Column::new("LEVELS_LIST", ColumnType::String).nullable(true),
        Column::new("DESCRIPTION", ColumnType::String).nullable(true),
        Column::new("MEASUREGROUP_NAME", ColumnType::String).nullable(true),
        Column::new("MEASURE_DISPLAY_FOLDER", ColumnType::String).nullable(true),
        Column::new("DEFAULT_FORMAT_STRING", ColumnType::String).nullable(true),
        Column::new("MEASURE_VISIBILITY", ColumnType::UnsignedShort).nullable(true),
        Column::new("CUBE_SOURCE", ColumnType::UnsignedShort).nullable(true),
    ]);
    for cube in &schema.cubes {
        let levels_list = cube_levels_list(schema, cube);
        for measure in &cube.measures {
            let mut row = measure_row(
                schema,
                cube,
                &measure.name,
                &measure.name,
                measure_aggregator(&measure.aggregator),
                if is_count_aggregator(&measure.aggregator) {
                    3
                } else {
                    5
                },
                measure.visible,
            );
            row.insert("LEVELS_LIST", levels_list.clone());
            if let Some(format_string) = &measure.format_string {
                row.insert("DEFAULT_FORMAT_STRING", format_string.clone());
            }
            rowset.push(row);
        }
        for member in cube
            .calculated_members
            .iter()
            .filter(|member| member.dimension.eq_ignore_ascii_case("Measures"))
        {
            let caption = member.caption.as_deref().unwrap_or(&member.name);
            let mut row = measure_row(
                schema,
                cube,
                &member.name,
                caption,
                127,
                130,
                member.visible,
            );
            row.insert("EXPRESSION", member.formula.clone());
            if let Some(format_string) = &member.format_string {
                row.insert("DEFAULT_FORMAT_STRING", format_string.clone());
            }
            rowset.push(row);
        }
    }
    rowset
}

fn measure_row(
    schema: &Schema,
    cube: &Cube,
    name: &str,
    caption: &str,
    aggregator: i64,
    data_type: i64,
    visible: bool,
) -> Row {
    let mut row = metadata_row(schema, &cube.name);
    row.insert("MEASURE_NAME", name.to_owned());
    row.insert(
        "MEASURE_UNIQUE_NAME",
        format!("[Measures].{}", quote_identifier(name)),
    );
    row.insert("MEASURE_CAPTION", caption.to_owned());
    row.insert("MEASURE_AGGREGATOR", ScalarValue::Integer(aggregator));
    row.insert("DATA_TYPE", ScalarValue::Integer(data_type));
    row.insert("MEASURE_IS_VISIBLE", ScalarValue::Boolean(visible));
    row.insert(
        "DESCRIPTION",
        format!("{} Cube - {} Member", cube.name, name),
    );
    row.insert("MEASUREGROUP_NAME", cube.name.clone());
    row.insert("MEASURE_DISPLAY_FOLDER", String::new());
    row.insert(
        "MEASURE_VISIBILITY",
        ScalarValue::Integer(if visible { 1 } else { 2 }),
    );
    row.insert("CUBE_SOURCE", ScalarValue::Integer(1));
    row
}

struct IntrinsicProperty {
    name: &'static str,
    data_type: i64,
}

const MEMBER_PROPERTIES: &[IntrinsicProperty] = &[
    IntrinsicProperty {
        name: "MEMBER_NAME",
        data_type: 130,
    },
    IntrinsicProperty {
        name: "MEMBER_UNIQUE_NAME",
        data_type: 130,
    },
    IntrinsicProperty {
        name: "MEMBER_CAPTION",
        data_type: 130,
    },
    IntrinsicProperty {
        name: "MEMBER_TYPE",
        data_type: 3,
    },
    IntrinsicProperty {
        name: "MEMBER_ORDINAL",
        data_type: 3,
    },
    IntrinsicProperty {
        name: "LEVEL_NUMBER",
        data_type: 3,
    },
    IntrinsicProperty {
        name: "LEVEL_UNIQUE_NAME",
        data_type: 130,
    },
    IntrinsicProperty {
        name: "PARENT_UNIQUE_NAME",
        data_type: 130,
    },
    IntrinsicProperty {
        name: "PARENT_COUNT",
        data_type: 3,
    },
    IntrinsicProperty {
        name: "CHILDREN_CARDINALITY",
        data_type: 3,
    },
    IntrinsicProperty {
        name: "DISPLAY_INFO",
        data_type: 3,
    },
    IntrinsicProperty {
        name: "DEPTH",
        data_type: 3,
    },
];

const CELL_PROPERTIES: &[IntrinsicProperty] = &[
    IntrinsicProperty {
        name: "VALUE",
        data_type: 12,
    },
    IntrinsicProperty {
        name: "FORMATTED_VALUE",
        data_type: 130,
    },
    IntrinsicProperty {
        name: "CELL_ORDINAL",
        data_type: 3,
    },
    IntrinsicProperty {
        name: "FORMAT_STRING",
        data_type: 130,
    },
    IntrinsicProperty {
        name: "BACK_COLOR",
        data_type: 19,
    },
    IntrinsicProperty {
        name: "FORE_COLOR",
        data_type: 19,
    },
    IntrinsicProperty {
        name: "FONT_NAME",
        data_type: 130,
    },
    IntrinsicProperty {
        name: "FONT_SIZE",
        data_type: 18,
    },
    IntrinsicProperty {
        name: "FONT_FLAGS",
        data_type: 3,
    },
    IntrinsicProperty {
        name: "NON_EMPTY_BEHAVIOR",
        data_type: 18,
    },
    IntrinsicProperty {
        name: "SOLVE_ORDER",
        data_type: 3,
    },
    IntrinsicProperty {
        name: "UPDATEABLE",
        data_type: 3,
    },
    IntrinsicProperty {
        name: "VISIBLE",
        data_type: 11,
    },
    IntrinsicProperty {
        name: "EXPRESSION",
        data_type: 130,
    },
];

fn discover_properties(schema: &Schema) -> Rowset {
    let mut rowset = Rowset::new(vec![
        Column::new("CATALOG_NAME", ColumnType::String).nullable(true),
        Column::new("SCHEMA_NAME", ColumnType::String).nullable(true),
        Column::new("CUBE_NAME", ColumnType::String).nullable(true),
        Column::new("DIMENSION_UNIQUE_NAME", ColumnType::String).nullable(true),
        Column::new("HIERARCHY_UNIQUE_NAME", ColumnType::String).nullable(true),
        Column::new("LEVEL_UNIQUE_NAME", ColumnType::String).nullable(true),
        Column::new("MEMBER_UNIQUE_NAME", ColumnType::String).nullable(true),
        Column::new("PROPERTY_TYPE", ColumnType::Short),
        Column::new("PROPERTY_NAME", ColumnType::String),
        Column::new("PROPERTY_CAPTION", ColumnType::String),
        Column::new("DATA_TYPE", ColumnType::UnsignedShort),
        Column::new("PROPERTY_CONTENT_TYPE", ColumnType::Short).nullable(true),
        Column::new("DESCRIPTION", ColumnType::String).nullable(true),
        Column::new("PROPERTY_ORIGIN", ColumnType::UnsignedShort).nullable(true),
        Column::new("CUBE_SOURCE", ColumnType::UnsignedShort).nullable(true),
        Column::new("PROPERTY_VISIBILITY", ColumnType::UnsignedShort).nullable(true),
    ]);
    for cube in &schema.cubes {
        for property in CELL_PROPERTIES {
            let mut row = property_row(schema, cube, property.name, property.data_type, 2);
            row.insert(
                "DESCRIPTION",
                format!("{} Cube - {} Cell Property", cube.name, property.name),
            );
            row.insert("CUBE_SOURCE", ScalarValue::Integer(1));
            rowset.push(row);
        }
        for cube_dimension in cube_dimensions(schema, cube) {
            let dimension = cube_dimension.dimension;
            for hierarchy in &dimension.hierarchies {
                let hierarchy_name = hierarchy.display_name(&dimension.name);
                let hierarchy_unique_name =
                    hierarchy_unique_name(cube_dimension.name, dimension, hierarchy);
                for level in &hierarchy.levels {
                    let level_unique_name = level_unique_name(&hierarchy_unique_name, level);
                    for property in MEMBER_PROPERTIES {
                        let mut row =
                            property_row(schema, cube, property.name, property.data_type, 1);
                        row.insert(
                            "DIMENSION_UNIQUE_NAME",
                            quote_identifier(cube_dimension.name),
                        );
                        row.insert("HIERARCHY_UNIQUE_NAME", hierarchy_unique_name.clone());
                        row.insert("LEVEL_UNIQUE_NAME", level_unique_name.clone());
                        row.insert(
                            "DESCRIPTION",
                            format!(
                                "{} Cube - {} Hierarchy - {} Level - {} Property",
                                cube.name, hierarchy_name, level.name, property.name
                            ),
                        );
                        row.insert("CUBE_SOURCE", ScalarValue::Integer(2));
                        rowset.push(row);
                    }
                    for property in &level.properties {
                        let mut row = property_row(
                            schema,
                            cube,
                            &property.name,
                            property_data_type(property.value_type.as_deref()),
                            1,
                        );
                        row.insert(
                            "DIMENSION_UNIQUE_NAME",
                            quote_identifier(cube_dimension.name),
                        );
                        row.insert("HIERARCHY_UNIQUE_NAME", hierarchy_unique_name.clone());
                        row.insert("LEVEL_UNIQUE_NAME", level_unique_name.clone());
                        row.insert(
                            "DESCRIPTION",
                            format!(
                                "{} Cube - {} Hierarchy - {} Level - {} Property",
                                cube.name, hierarchy_name, level.name, property.name
                            ),
                        );
                        row.insert("PROPERTY_ORIGIN", ScalarValue::Integer(1));
                        row.insert("CUBE_SOURCE", ScalarValue::Integer(2));
                        rowset.push(row);
                    }
                }
            }
        }
    }
    rowset
}

fn property_row(
    schema: &Schema,
    cube: &Cube,
    name: &str,
    data_type: i64,
    property_type: i64,
) -> Row {
    let mut row = metadata_row(schema, &cube.name);
    row.insert("PROPERTY_TYPE", ScalarValue::Integer(property_type));
    row.insert("PROPERTY_NAME", name.to_owned());
    row.insert("PROPERTY_CAPTION", name.to_owned());
    row.insert("DATA_TYPE", ScalarValue::Integer(data_type));
    row.insert("PROPERTY_CONTENT_TYPE", ScalarValue::Integer(0));
    row.insert("PROPERTY_ORIGIN", ScalarValue::Integer(2));
    row.insert("PROPERTY_VISIBILITY", ScalarValue::Integer(1));
    row
}

struct FunctionDefinition {
    name: &'static str,
    description: &'static str,
    parameters: &'static str,
    return_type: i64,
}

const SUPPORTED_FUNCTIONS: &[FunctionDefinition] = &[
    FunctionDefinition {
        name: "CrossJoin",
        description: "Returns the cross product of two sets.",
        parameters: "Set, Set",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Hierarchize",
        description: "Orders members of a set by hierarchy.",
        parameters: "Set",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Head",
        description: "Returns the first elements of a set.",
        parameters: "Set[, Numeric Expression]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Tail",
        description: "Returns the last elements of a set.",
        parameters: "Set[, Numeric Expression]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Filter",
        description: "Filters a set by a boolean expression.",
        parameters: "Set, Boolean Expression",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Union",
        description: "Returns the union of two or more sets.",
        parameters: "Set, Set[, ...]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Intersect",
        description: "Returns tuples present in both sets.",
        parameters: "Set, Set",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Except",
        description: "Returns tuples from the first set that are absent from the second.",
        parameters: "Set, Set",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Distinct",
        description: "Removes duplicate tuples from a set.",
        parameters: "Set",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Subset",
        description: "Returns a zero-based subset of tuples.",
        parameters: "Set, Numeric Expression[, Numeric Expression]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Order",
        description: "Sorts a set by an expression.",
        parameters: "Set, Expression[, ASC | DESC | BASC | BDESC]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "TopCount",
        description: "Returns the highest-ranked tuples.",
        parameters: "Set, Numeric Expression[, Numeric Expression]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "BottomCount",
        description: "Returns the lowest-ranked tuples.",
        parameters: "Set, Numeric Expression[, Numeric Expression]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "TopSum",
        description: "Returns highest-ranked tuples up to a cumulative sum.",
        parameters: "Set, Numeric Expression, Numeric Expression",
        return_type: 12,
    },
    FunctionDefinition {
        name: "BottomSum",
        description: "Returns lowest-ranked tuples up to a cumulative sum.",
        parameters: "Set, Numeric Expression, Numeric Expression",
        return_type: 12,
    },
    FunctionDefinition {
        name: "TopPercent",
        description: "Returns highest-ranked tuples up to a percentage of the total.",
        parameters: "Set, Numeric Expression, Numeric Expression",
        return_type: 12,
    },
    FunctionDefinition {
        name: "BottomPercent",
        description: "Returns lowest-ranked tuples up to a percentage of the total.",
        parameters: "Set, Numeric Expression, Numeric Expression",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Generate",
        description: "Evaluates a set expression for each tuple of another set.",
        parameters: "Set, Set[, ALL]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Descendants",
        description: "Returns descendants of a member at a level or distance.",
        parameters: "Member, Level | Numeric Expression[, Flag]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "IIF",
        description: "Returns one of two expressions based on a condition.",
        parameters: "Boolean Expression, Expression, Expression",
        return_type: 12,
    },
    FunctionDefinition {
        name: "CoalesceEmpty",
        description: "Returns the first non-null expression.",
        parameters: "Expression[, ...]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "IsEmpty",
        description: "Tests whether an expression evaluates to null.",
        parameters: "Expression",
        return_type: 11,
    },
    FunctionDefinition {
        name: "Aggregate",
        description: "Aggregates a set using the measure aggregation function.",
        parameters: "Set[, Numeric Expression]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Sum",
        description: "Returns the sum over a set.",
        parameters: "Set[, Numeric Expression]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Avg",
        description: "Returns the average over a set.",
        parameters: "Set[, Numeric Expression]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Count",
        description: "Counts tuples or non-empty values in a set.",
        parameters: "Set[, EXCLUDEEMPTY]",
        return_type: 3,
    },
    FunctionDefinition {
        name: "Min",
        description: "Returns the minimum value over a set.",
        parameters: "Set[, Numeric Expression]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Max",
        description: "Returns the maximum value over a set.",
        parameters: "Set[, Numeric Expression]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Median",
        description: "Returns the median value over a set.",
        parameters: "Set[, Numeric Expression]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Variance",
        description: "Returns the sample variance over a set.",
        parameters: "Set[, Numeric Expression]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "VarianceP",
        description: "Returns the population variance over a set.",
        parameters: "Set[, Numeric Expression]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "PeriodsToDate",
        description: "Returns periods from the beginning of a level through a member.",
        parameters: "[Level][, Member]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "YTD",
        description: "Returns year-to-date periods.",
        parameters: "[Member]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "QTD",
        description: "Returns quarter-to-date periods.",
        parameters: "[Member]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "MTD",
        description: "Returns month-to-date periods.",
        parameters: "[Member]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "OpeningPeriod",
        description: "Returns the first descendant at a level.",
        parameters: "[Level][, Member]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "ClosingPeriod",
        description: "Returns the last descendant at a level.",
        parameters: "[Level][, Member]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Cousin",
        description: "Returns a corresponding member under another ancestor.",
        parameters: "Member, Member",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Parent",
        description: "Returns the parent of a member.",
        parameters: "Member",
        return_type: 12,
    },
    FunctionDefinition {
        name: "PrevMember",
        description: "Returns the previous member in a level.",
        parameters: "Member",
        return_type: 12,
    },
    FunctionDefinition {
        name: "NextMember",
        description: "Returns the next member in a level.",
        parameters: "Member",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Lag",
        description: "Returns a member at a backward offset in a level.",
        parameters: "Member[, Numeric Expression]",
        return_type: 12,
    },
    FunctionDefinition {
        name: "Lead",
        description: "Returns a member at a forward offset in a level.",
        parameters: "Member[, Numeric Expression]",
        return_type: 12,
    },
];

fn discover_functions() -> Rowset {
    let mut rowset = Rowset::new(vec![
        Column::new("FUNCTION_NAME", ColumnType::String),
        Column::new("DESCRIPTION", ColumnType::String).nullable(true),
        Column::new("PARAMETER_LIST", ColumnType::String).nullable(true),
        Column::new("RETURN_TYPE", ColumnType::Integer),
        Column::new("ORIGIN", ColumnType::Integer),
        Column::new("INTERFACE_NAME", ColumnType::String),
        Column::new("LIBRARY_NAME", ColumnType::String).nullable(true),
        Column::new("CAPTION", ColumnType::String).nullable(true),
    ]);
    for function in SUPPORTED_FUNCTIONS {
        let mut row = Row::default();
        row.insert("FUNCTION_NAME", function.name.to_owned());
        row.insert("DESCRIPTION", function.description.to_owned());
        row.insert("PARAMETER_LIST", function.parameters.to_owned());
        row.insert("RETURN_TYPE", ScalarValue::Integer(function.return_type));
        row.insert("ORIGIN", ScalarValue::Integer(1));
        row.insert("INTERFACE_NAME", String::new());
        row.insert("CAPTION", function.name.to_owned());
        rowset.push(row);
    }
    rowset
}

fn metadata_row(schema: &Schema, cube_name: &str) -> Row {
    let mut row = Row::default();
    row.insert("CATALOG_NAME", schema.name.clone());
    row.insert("SCHEMA_NAME", schema.name.clone());
    row.insert("CUBE_NAME", cube_name.to_owned());
    row
}

fn quote_identifier(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

fn hierarchy_unique_name(
    dimension_name: &str,
    dimension: &Dimension,
    hierarchy: &Hierarchy,
) -> String {
    let hierarchy_name = hierarchy.display_name(&dimension.name);
    if hierarchy.name.as_deref().is_none_or(str::is_empty) || hierarchy_name == dimension.name {
        quote_identifier(dimension_name)
    } else {
        format!(
            "{}.{}",
            quote_identifier(dimension_name),
            quote_identifier(&hierarchy_name)
        )
    }
}

fn level_unique_name(hierarchy_unique_name: &str, level: &Level) -> String {
    format!(
        "{}.{}",
        hierarchy_unique_name,
        quote_identifier(&level.name)
    )
}

fn configured_member_name(hierarchy_unique_name: &str, configured: &str) -> String {
    if configured.starts_with('[') && configured.contains('.') {
        configured.to_owned()
    } else {
        format!(
            "{}.{}",
            hierarchy_unique_name,
            quote_identifier(configured.trim_matches(['[', ']']))
        )
    }
}

fn dimension_type(dimension: &Dimension) -> i64 {
    match dimension.dimension_type.as_deref() {
        Some(value) if value.eq_ignore_ascii_case("Time") => 1,
        Some(value) if value.eq_ignore_ascii_case("Measure") => 2,
        _ => 3,
    }
}

fn level_type(level: &Level) -> i64 {
    match level.level_type.as_deref().unwrap_or("Regular") {
        value if value.eq_ignore_ascii_case("All") => 0x0001,
        value if value.eq_ignore_ascii_case("Calculated") => 0x0002,
        value if value.eq_ignore_ascii_case("TimeYears") => 0x0014,
        value if value.eq_ignore_ascii_case("TimeHalfYear") => 0x0024,
        value if value.eq_ignore_ascii_case("TimeQuarters") => 0x0044,
        value if value.eq_ignore_ascii_case("TimeMonths") => 0x0084,
        value if value.eq_ignore_ascii_case("TimeWeeks") => 0x0104,
        value if value.eq_ignore_ascii_case("TimeDays") => 0x0204,
        value if value.eq_ignore_ascii_case("TimeHours") => 0x0304,
        value if value.eq_ignore_ascii_case("TimeMinutes") => 0x0404,
        value if value.eq_ignore_ascii_case("TimeSeconds") => 0x0804,
        value if value.eq_ignore_ascii_case("TimeUndefined") => 0x1004,
        _ => 0,
    }
}

fn measure_aggregator(aggregator: &str) -> i64 {
    match aggregator {
        value if value.eq_ignore_ascii_case("sum") => 1,
        value if value.eq_ignore_ascii_case("count") => 2,
        value if value.eq_ignore_ascii_case("min") => 3,
        value if value.eq_ignore_ascii_case("max") => 4,
        value if value.eq_ignore_ascii_case("avg") => 5,
        value if value.eq_ignore_ascii_case("var") || value.eq_ignore_ascii_case("variance") => 6,
        value if value.eq_ignore_ascii_case("std") || value.eq_ignore_ascii_case("stddev") => 7,
        _ => 0,
    }
}

fn is_count_aggregator(aggregator: &str) -> bool {
    aggregator.eq_ignore_ascii_case("count") || aggregator.eq_ignore_ascii_case("distinct-count")
}

fn property_data_type(value_type: Option<&str>) -> i64 {
    match value_type.unwrap_or("String") {
        value if value.eq_ignore_ascii_case("Boolean") => 11,
        value
            if value.eq_ignore_ascii_case("Integer")
                || value.eq_ignore_ascii_case("UnsignedInteger")
                || value.eq_ignore_ascii_case("Numeric")
                || value.eq_ignore_ascii_case("Decimal")
                || value.eq_ignore_ascii_case("Double") =>
        {
            5
        }
        _ => 130,
    }
}

fn cube_levels_list(schema: &Schema, cube: &Cube) -> String {
    let mut levels = Vec::new();
    for cube_dimension in cube_dimensions(schema, cube) {
        for hierarchy in &cube_dimension.dimension.hierarchies {
            if let Some(level) = hierarchy.levels.last() {
                let hierarchy_name =
                    hierarchy_unique_name(cube_dimension.name, cube_dimension.dimension, hierarchy);
                levels.push(level_unique_name(&hierarchy_name, level));
            }
        }
    }
    levels.join(",")
}

fn sort_rows(rowset: &mut Rowset) {
    rowset.rows.sort_by(|left, right| {
        for column in &rowset.columns {
            let ordering = compare_optional_values(left.get(&column.name), right.get(&column.name));
            if ordering != Ordering::Equal {
                return ordering;
            }
        }
        Ordering::Equal
    });
}

fn compare_optional_values(
    left: Option<&[ScalarValue]>,
    right: Option<&[ScalarValue]>,
) -> Ordering {
    let left = left.and_then(|values| values.iter().find(|value| !value.is_null()));
    let right = right.and_then(|values| values.iter().find(|value| !value.is_null()));
    match (left, right) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(ScalarValue::Integer(left)), Some(ScalarValue::Integer(right))) => left.cmp(right),
        (Some(ScalarValue::Number(left)), Some(ScalarValue::Number(right))) => left.cmp(right),
        (Some(ScalarValue::Boolean(left)), Some(ScalarValue::Boolean(right))) => left.cmp(right),
        (Some(left), Some(right)) => {
            let left_folded = left.to_string().to_lowercase();
            let right_folded = right.to_string().to_lowercase();
            left_folded
                .cmp(&right_folded)
                .then_with(|| left.to_string().cmp(&right.to_string()))
        }
    }
}

fn apply_restrictions(mut rowset: Rowset, restrictions: &BTreeMap<String, Vec<String>>) -> Rowset {
    rowset.rows.retain(|row| {
        restrictions.iter().all(|(column, expected)| {
            let actual = row.get(column).unwrap_or_default();
            if column == "PROPERTY_TYPE" {
                expected.iter().any(|expected| {
                    let Ok(mask) = expected.parse::<i64>() else {
                        return false;
                    };
                    actual.iter().any(|value| match value {
                        ScalarValue::Integer(property_type) => property_type & mask != 0,
                        _ => false,
                    })
                })
            } else {
                expected.iter().any(|expected| {
                    actual
                        .iter()
                        .any(|value| !value.is_null() && value.to_string() == *expected)
                })
            }
        })
    });
    rowset
}

#[derive(Clone, Copy)]
enum TabularMemberField {
    Dimension,
    Hierarchy,
    Level,
    UniqueName,
    Caption,
}

impl TabularMemberField {
    const ALL: [Self; 5] = [
        Self::Dimension,
        Self::Hierarchy,
        Self::Level,
        Self::UniqueName,
        Self::Caption,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Dimension => "DIMENSION_UNIQUE_NAME",
            Self::Hierarchy => "HIERARCHY_UNIQUE_NAME",
            Self::Level => "LEVEL_UNIQUE_NAME",
            Self::UniqueName => "MEMBER_UNIQUE_NAME",
            Self::Caption => "MEMBER_CAPTION",
        }
    }

    fn value(self, member: &mondrian::Member) -> String {
        match self {
            Self::Dimension => member.dimension.clone(),
            Self::Hierarchy => member.hierarchy.clone(),
            Self::Level => member.level.clone(),
            Self::UniqueName => member.unique_name.clone(),
            Self::Caption => member.caption.clone(),
        }
    }
}

struct TabularMemberColumn {
    axis: usize,
    slot: usize,
    field: TabularMemberField,
    name: String,
}

pub fn query_result_to_tabular(result: &QueryResult) -> Result<Rowset> {
    let mut member_columns = Vec::new();
    for (axis_index, axis) in result.axes.iter().enumerate() {
        let width = axis
            .positions
            .iter()
            .map(|position| position.members.len())
            .max()
            .unwrap_or(0);
        for slot in 0..width {
            let hierarchy = axis
                .positions
                .iter()
                .find_map(|position| position.members.get(slot))
                .map(|member| member.hierarchy.as_str())
                .unwrap_or("Member");
            for field in TabularMemberField::ALL {
                member_columns.push(TabularMemberColumn {
                    axis: axis_index,
                    slot,
                    field,
                    name: format!(
                        "{}[{slot}] {} {}",
                        axis.ordinal.name(),
                        hierarchy,
                        field.name()
                    ),
                });
            }
        }
    }

    let mut columns = member_columns
        .iter()
        .map(|column| Column::new(&column.name, ColumnType::String).nullable(true))
        .collect::<Vec<_>>();
    columns.push(Column::new("VALUE", tabular_value_type(result)).nullable(true));
    columns.push(Column::new("FORMATTED_VALUE", ColumnType::String));

    let lengths = result
        .axes
        .iter()
        .map(|axis| axis.positions.len())
        .collect::<Vec<_>>();
    let cell_count = lengths.iter().try_fold(1usize, |total, length| {
        total
            .checked_mul(*length)
            .ok_or_else(|| Error::ResultLimit("tabular cell ordinal overflow".into()))
    })?;
    let mut cells = result.cells.iter().collect::<Vec<_>>();
    cells.sort_by_key(|cell| cell.ordinal);

    let mut rowset = Rowset::new(columns);
    for cell in cells {
        if cell.ordinal >= cell_count {
            return Err(Error::Validation(format!(
                "cell ordinal {} is outside the tabular result size {cell_count}",
                cell.ordinal
            )));
        }
        let coordinates = tabular_coordinates(cell.ordinal, &lengths);
        let mut row = Row::default();
        for column in &member_columns {
            let member = result.axes[column.axis]
                .positions
                .get(coordinates[column.axis])
                .and_then(|position| position.members.get(column.slot));
            if let Some(member) = member {
                row.insert(&column.name, column.field.value(member));
            }
        }
        if !cell.value.is_null() {
            row.insert("VALUE", cell.value.clone());
        }
        row.insert("FORMATTED_VALUE", cell.formatted_value.clone());
        rowset.push(row);
    }
    Ok(rowset)
}

fn tabular_coordinates(mut ordinal: usize, lengths: &[usize]) -> Vec<usize> {
    let mut coordinates = vec![0; lengths.len()];
    for index in (0..lengths.len()).rev() {
        if lengths[index] > 0 {
            coordinates[index] = ordinal % lengths[index];
            ordinal /= lengths[index];
        }
    }
    coordinates
}

fn tabular_value_type(result: &QueryResult) -> ColumnType {
    let mut values = result
        .cells
        .iter()
        .map(|cell| &cell.value)
        .filter(|value| !value.is_null());
    let Some(first) = values.next() else {
        return ColumnType::String;
    };
    let is_number =
        |value: &&ScalarValue| matches!(value, ScalarValue::Number(_) | ScalarValue::NonFinite(_));
    if is_number(&first) && values.clone().all(|value| is_number(&value)) {
        let finite = matches!(first, ScalarValue::Number(_))
            && values.all(|value| matches!(value, ScalarValue::Number(_)));
        return if finite {
            ColumnType::Decimal
        } else {
            ColumnType::Double
        };
    }
    let first_discriminant = std::mem::discriminant(first);
    if !values.any(|value| std::mem::discriminant(value) != first_discriminant) {
        match first {
            ScalarValue::Boolean(_) => ColumnType::Boolean,
            ScalarValue::Integer(_) => ColumnType::Long,
            _ => ColumnType::String,
        }
    } else {
        ColumnType::String
    }
}

fn string_value(value: &str) -> ScalarValue {
    ScalarValue::String(value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_xml::assert_canonical_eq;
    use crate::{encode_element_name, handle, serialize_discover_response};
    use mondrian::{Axis, AxisOrdinal, Cell, Member, Position};

    fn schema() -> Schema {
        Schema::parse(
            r##"<Schema name="FoodMart" description="Sales &amp; inventory">
              <Dimension name="Customers" type="Other">
                <Hierarchy hasAll="true" allMemberName="All Customers" defaultMember="A">
                  <Level name="Country" column="country" type="String" uniqueMembers="true">
                    <Property name="A &amp; B" column="a_b" type="String"/>
                  </Level>
                  <Level name="City" column="city" type="String"/>
                </Hierarchy>
              </Dimension>
              <Cube name="Sales">
                <Table name="sales_fact"/>
                <DimensionUsage source="Customers" name="Customer Alias" foreignKey="customer_id"/>
                <Dimension name="Region">
                  <Hierarchy hasAll="false">
                    <Level name="Region Name" column="region_name" type="String"/>
                  </Hierarchy>
                </Dimension>
                <Measure name="Unit Sales" column="unit_sales" aggregator="sum" formatString="#,##0"/>
                <CalculatedMember name="Profit" dimension="Measures" formula="1 &lt; 2" caption="Profit &amp; Loss" visible="true"/>
              </Cube>
              <Cube name="HR">
                <Table name="employee"/>
                <Measure name="Employees" column="employee_id" aggregator="count"/>
              </Cube>
            </Schema>"##,
        )
        .unwrap()
    }

    fn request(request_type: &str) -> DiscoverRequest {
        DiscoverRequest {
            request_type: request_type.into(),
            restrictions: BTreeMap::new(),
            properties: crate::PropertyList::default(),
            context: RequestContext::default(),
        }
    }

    #[test]
    fn discovers_datasource_without_advertising_authentication() {
        let rowset = discover_schema(&schema(), &request("DISCOVER_DATASOURCES")).unwrap();
        assert_eq!(rowset.rows.len(), 1);
        let row = &rowset.rows[0];
        assert_eq!(
            row.get("DataSourceName").unwrap()[0].to_string(),
            "FoodMart"
        );
        assert_eq!(
            row.get("AuthenticationMode").unwrap()[0].to_string(),
            "Unauthenticated"
        );
        assert_eq!(row.get("ProviderType").unwrap().len(), 2);
    }

    #[test]
    fn discovers_catalog_and_both_cube_request_names() {
        let catalogs = discover_schema(&schema(), &request("DBSCHEMA_CATALOGS")).unwrap();
        assert_eq!(catalogs.rows.len(), 1);
        assert_eq!(
            catalogs.rows[0].get("DESCRIPTION").unwrap()[0].to_string(),
            "Sales & inventory"
        );
        for request_type in ["MDSCHEMA_CUBES", "DBSCHEMA_CUBES"] {
            let cubes = discover_schema(&schema(), &request(request_type)).unwrap();
            let names: Vec<_> = cubes
                .rows
                .iter()
                .map(|row| row.get("CUBE_NAME").unwrap()[0].to_string())
                .collect();
            assert_eq!(names, ["HR", "Sales"]);
        }
    }

    #[test]
    fn discover_applies_restrictions() {
        let mut request = request("MDSCHEMA_CUBES");
        request
            .restrictions
            .insert("CUBE_NAME".into(), vec!["HR".into()]);
        let cubes = discover_schema(&schema(), &request).unwrap();
        assert_eq!(cubes.rows.len(), 1);
        assert_eq!(cubes.rows[0].get("CUBE_NAME").unwrap()[0].to_string(), "HR");
    }

    #[test]
    fn unknown_discover_request_is_an_error() {
        let error = discover_schema(&schema(), &request("MDSCHEMA_UNKNOWN")).unwrap_err();
        assert!(matches!(error, Error::Unsupported(_)));
    }

    #[test]
    fn unvalidated_credentials_are_rejected_without_leaking_secrets() {
        let context = RequestContext {
            username: Some("user".into()),
            password: Some("secret".into()),
            ..RequestContext::default()
        };
        let error = validate_context(&context).unwrap_err();
        assert!(matches!(error, Error::Unsupported(_)));
        assert!(!error.to_string().contains("secret"));
        assert!(!format!("{context:?}").contains("secret"));
    }

    struct SchemaEngine {
        schema: Schema,
    }

    #[async_trait::async_trait]
    impl XmlaEngine for SchemaEngine {
        async fn discover(&self, request: DiscoverRequest) -> Result<Rowset> {
            discover_schema(&self.schema, &request)
        }

        async fn execute(&self, _: ExecuteRequest) -> Result<ExecuteResult> {
            Err(Error::Unsupported(
                "metadata engine cannot execute MDX".into(),
            ))
        }
    }

    struct QueryEngine {
        result: QueryResult,
    }

    #[async_trait::async_trait]
    impl XmlaEngine for QueryEngine {
        async fn discover(&self, _: DiscoverRequest) -> Result<Rowset> {
            Err(Error::Unsupported(
                "query engine cannot discover metadata".into(),
            ))
        }

        async fn execute(&self, request: ExecuteRequest) -> Result<ExecuteResult> {
            if request
                .properties
                .get("Format")
                .is_some_and(|format| format.eq_ignore_ascii_case("Tabular"))
            {
                query_result_to_tabular(&self.result).map(ExecuteResult::Rowset)
            } else {
                Ok(ExecuteResult::Multidimensional(self.result.clone()))
            }
        }
    }

    fn metadata_soap(request_type: &str, restrictions: &str) -> String {
        format!(
            r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
              <s:Body><Discover xmlns="urn:schemas-microsoft-com:xml-analysis">
                <RequestType>{request_type}</RequestType>
                <Restrictions><RestrictionList>{restrictions}</RestrictionList></Restrictions>
                <Properties><PropertyList><Content>Data</Content></PropertyList></Properties>
              </Discover></s:Body>
            </s:Envelope>"#
        )
    }

    fn execute_soap(format: Option<&str>) -> String {
        let format = format
            .map(|format| format!("<Format>{format}</Format>"))
            .unwrap_or_default();
        format!(
            r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
              <s:Body><Execute xmlns="urn:schemas-microsoft-com:xml-analysis">
                <Command><Statement>SELECT ON COLUMNS FROM Sales</Statement></Command>
                <Properties><PropertyList>{format}<Content>Data</Content></PropertyList></Properties>
              </Execute></s:Body>
            </s:Envelope>"#
        )
    }

    fn row_bodies(response: &str) -> Vec<&str> {
        response
            .split("<row>")
            .skip(1)
            .map(|row| row.split("</row>").next().unwrap())
            .collect()
    }

    fn member(hierarchy: &str, caption: &str) -> Member {
        Member {
            unique_name: format!("{hierarchy}.[{caption}]"),
            caption: caption.into(),
            dimension: hierarchy.into(),
            hierarchy: hierarchy.into(),
            level: format!("{hierarchy}.[Level]"),
        }
    }

    fn cell(ordinal: usize, value: ScalarValue, formatted_value: &str) -> Cell {
        Cell {
            ordinal,
            value,
            formatted_value: formatted_value.into(),
            properties: BTreeMap::new(),
        }
    }

    #[test]
    fn metadata_rowsets_contain_required_columns_and_stable_names() {
        let schema = schema();
        let required = [
            (
                "MDSCHEMA_DIMENSIONS",
                &[
                    "CUBE_NAME",
                    "DIMENSION_NAME",
                    "DIMENSION_UNIQUE_NAME",
                    "DIMENSION_CAPTION",
                    "DIMENSION_ORDINAL",
                    "DIMENSION_TYPE",
                    "DEFAULT_HIERARCHY",
                ][..],
            ),
            (
                "MDSCHEMA_HIERARCHIES",
                &[
                    "CUBE_NAME",
                    "DIMENSION_UNIQUE_NAME",
                    "HIERARCHY_NAME",
                    "HIERARCHY_UNIQUE_NAME",
                    "HIERARCHY_CAPTION",
                    "HIERARCHY_ORDINAL",
                    "DIMENSION_IS_SHARED",
                ][..],
            ),
            (
                "MDSCHEMA_LEVELS",
                &[
                    "CUBE_NAME",
                    "DIMENSION_UNIQUE_NAME",
                    "HIERARCHY_UNIQUE_NAME",
                    "LEVEL_NAME",
                    "LEVEL_UNIQUE_NAME",
                    "LEVEL_CAPTION",
                    "LEVEL_NUMBER",
                    "LEVEL_TYPE",
                ][..],
            ),
            (
                "MDSCHEMA_MEASURES",
                &[
                    "CUBE_NAME",
                    "MEASURE_NAME",
                    "MEASURE_UNIQUE_NAME",
                    "MEASURE_CAPTION",
                    "MEASURE_AGGREGATOR",
                    "DATA_TYPE",
                    "MEASURE_IS_VISIBLE",
                ][..],
            ),
            (
                "MDSCHEMA_PROPERTIES",
                &[
                    "PROPERTY_TYPE",
                    "PROPERTY_NAME",
                    "PROPERTY_CAPTION",
                    "DATA_TYPE",
                ][..],
            ),
        ];
        for (request_type, columns) in required {
            let first = discover_schema(&schema, &request(request_type)).unwrap();
            let second = discover_schema(&schema, &request(request_type)).unwrap();
            assert_eq!(first, second);
            for column in columns {
                assert!(
                    first
                        .columns
                        .iter()
                        .any(|candidate| candidate.name == *column),
                    "{request_type} misses {column}"
                );
            }
        }

        let dimensions = discover_schema(&schema, &request("mdschema_dimensions")).unwrap();
        let names = dimensions
            .rows
            .iter()
            .map(|row| row.get("DIMENSION_NAME").unwrap()[0].to_string())
            .collect::<Vec<_>>();
        assert_eq!(names, ["Customer Alias", "Region"]);
    }

    #[tokio::test]
    async fn metadata_handle_calls_apply_cube_and_object_restrictions() {
        let engine = SchemaEngine { schema: schema() };
        let cases = [
            (
                "mDsChEmA_DiMeNsIoNs",
                "<CUBE_NAME>Sales</CUBE_NAME>",
                2,
                "<DIMENSION_UNIQUE_NAME>[Customer Alias]</DIMENSION_UNIQUE_NAME>",
            ),
            (
                "MDSCHEMA_HIERARCHIES",
                "<CUBE_NAME>Sales</CUBE_NAME><DIMENSION_UNIQUE_NAME>[Customer Alias]</DIMENSION_UNIQUE_NAME>",
                1,
                "<HIERARCHY_UNIQUE_NAME>[Customer Alias]</HIERARCHY_UNIQUE_NAME>",
            ),
            (
                "MDSCHEMA_LEVELS",
                "<CUBE_NAME>Sales</CUBE_NAME><LEVEL_NAME>Country</LEVEL_NAME>",
                1,
                "<LEVEL_UNIQUE_NAME>[Customer Alias].[Country]</LEVEL_UNIQUE_NAME>",
            ),
            (
                "MDSCHEMA_MEASURES",
                "<CUBE_NAME>Sales</CUBE_NAME><MEASURE_NAME>Unit Sales</MEASURE_NAME>",
                1,
                "<MEASURE_AGGREGATOR>1</MEASURE_AGGREGATOR>",
            ),
            (
                "MDSCHEMA_PROPERTIES",
                "<CUBE_NAME>Sales</CUBE_NAME><PROPERTY_NAME>A &amp; B</PROPERTY_NAME>",
                1,
                "<PROPERTY_NAME>A &amp; B</PROPERTY_NAME>",
            ),
        ];
        for (request_type, restrictions, row_count, expected) in cases {
            let response = handle(&metadata_soap(request_type, restrictions), &engine).await;
            assert!(!response.contains("SOAP-ENV:Fault"), "{response}");
            assert_eq!(row_bodies(&response).len(), row_count, "{response}");
            assert!(response.contains(expected), "{response}");
            assert!(!response.contains("<CUBE_NAME>HR</CUBE_NAME>"));
        }
    }

    #[tokio::test]
    async fn tabular_handle_serializes_two_axes_nulls_and_escaping() {
        let result = QueryResult {
            axes: vec![
                Axis {
                    ordinal: AxisOrdinal::Columns,
                    positions: vec![
                        Position {
                            members: vec![member("[Measures]", "Sales & Profit")],
                        },
                        Position {
                            members: vec![member("[Measures]", "Units")],
                        },
                    ],
                },
                Axis {
                    ordinal: AxisOrdinal::Rows,
                    positions: vec![
                        Position {
                            members: vec![member("[Customers]", "A <B>")],
                        },
                        Position {
                            members: vec![member("[Customers]", "Nobody & Co")],
                        },
                    ],
                },
            ],
            slicer: None,
            cells: vec![
                cell(0, ScalarValue::Integer(10), "10"),
                cell(1, ScalarValue::Null, "N/A & <null>"),
                cell(2, ScalarValue::Integer(30), "30"),
                cell(3, ScalarValue::Integer(40), "40"),
            ],
        };
        let engine = QueryEngine { result };
        let response = handle(&execute_soap(Some("Tabular")), &engine).await;
        assert!(!response.contains("SOAP-ENV:Fault"), "{response}");
        assert!(response.contains("urn:schemas-microsoft-com:xml-analysis:rowset"));
        let rows = row_bodies(&response);
        assert_eq!(rows.len(), 4, "{response}");

        let column_caption = encode_element_name("COLUMNS[0] [Measures] MEMBER_CAPTION");
        let row_caption = encode_element_name("ROWS[0] [Customers] MEMBER_CAPTION");
        assert!(rows[0].contains(&format!(
            "<{column_caption}>Sales &amp; Profit</{column_caption}>"
        )));
        assert!(rows[0].contains(&format!("<{row_caption}>A &lt;B&gt;</{row_caption}>")));
        assert!(rows[0].contains("<VALUE>10</VALUE>"));
        assert!(!rows[1].contains("<VALUE>"));
        assert!(rows[1].contains("<FORMATTED_VALUE>N/A &amp; &lt;null&gt;</FORMATTED_VALUE>"));
        assert!(rows[2].contains(&format!("<{column_caption}>Units</{column_caption}>")));
        assert!(rows[2].contains(&format!("<{row_caption}>A &lt;B&gt;</{row_caption}>")));
    }

    #[tokio::test]
    async fn tabular_handle_supports_zero_and_one_axis_and_native_default() {
        let zero_axis = QueryEngine {
            result: QueryResult {
                axes: vec![],
                slicer: None,
                cells: vec![cell(0, ScalarValue::String("zero & one".into()), "zero")],
            },
        };
        let response = handle(&execute_soap(Some("Tabular")), &zero_axis).await;
        let rows = row_bodies(&response);
        assert_eq!(rows.len(), 1, "{response}");
        assert!(rows[0].contains("<VALUE>zero &amp; one</VALUE>"));

        let one_axis = QueryEngine {
            result: QueryResult {
                axes: vec![Axis {
                    ordinal: AxisOrdinal::Columns,
                    positions: vec![
                        Position {
                            members: vec![member("[Customers]", "A")],
                        },
                        Position {
                            members: vec![member("[Customers]", "B")],
                        },
                    ],
                }],
                slicer: None,
                cells: vec![
                    cell(0, ScalarValue::Integer(1), "one"),
                    cell(1, ScalarValue::Integer(2), "two"),
                ],
            },
        };
        let response = handle(&execute_soap(Some("Tabular")), &one_axis).await;
        assert_eq!(row_bodies(&response).len(), 2, "{response}");

        let response = handle(&execute_soap(None), &one_axis).await;
        assert!(response.contains("urn:schemas-microsoft-com:xml-analysis:mddataset"));
        assert!(response.contains("<CellData>"));
    }

    fn sample_members_rowset(schema: &Schema) -> Rowset {
        let cube = schema.cube("Sales").unwrap();
        let dimensions = cube_dimensions(schema, cube);
        let dimension = dimensions
            .iter()
            .find(|dimension| dimension.name == "Customer Alias")
            .unwrap();
        let hierarchy = &dimension.dimension.hierarchies[0];
        let make_member = |unique_name: &str, caption: &str, level: &str| Member {
            unique_name: unique_name.into(),
            caption: caption.into(),
            dimension: "Customers".into(),
            hierarchy: "Customers".into(),
            level: level.into(),
        };
        let members = vec![
            make_member("[Customers].[All Customers]", "All Customers", "(All)"),
            make_member("[Customers].[A & B]", "A & B", "Country"),
            make_member("[Customers].[C]", "C", "Country"),
            make_member("[Customers].[A & B].[X]", "X <City>", "City"),
        ];
        let mut rowset = empty_members_rowset();
        append_members(&mut rowset, schema, cube, dimension, hierarchy, &members).unwrap();
        sort_rows(&mut rowset);
        assign_member_ordinals(&mut rowset);
        rowset
    }

    #[test]
    fn member_rows_map_unique_names_levels_and_parents() {
        let schema = schema();
        let rowset = sample_members_rowset(&schema);
        assert_eq!(rowset.rows.len(), 4);
        for column in [
            "CUBE_NAME",
            "DIMENSION_UNIQUE_NAME",
            "HIERARCHY_UNIQUE_NAME",
            "LEVEL_UNIQUE_NAME",
            "LEVEL_NUMBER",
            "MEMBER_ORDINAL",
            "MEMBER_NAME",
            "MEMBER_UNIQUE_NAME",
            "MEMBER_TYPE",
            "MEMBER_CAPTION",
            "PARENT_LEVEL",
            "PARENT_COUNT",
        ] {
            assert!(
                rowset
                    .columns
                    .iter()
                    .any(|candidate| candidate.name == column)
            );
        }
        assert_eq!(
            rowset
                .rows
                .iter()
                .map(|row| row.get("MEMBER_ORDINAL").unwrap()[0].to_string())
                .collect::<Vec<_>>(),
            ["0", "1", "2", "3"]
        );

        let all = rowset
            .rows
            .iter()
            .find(|row| row.get("MEMBER_TYPE").unwrap()[0].to_string() == "2")
            .unwrap();
        assert_eq!(all.get("LEVEL_NUMBER").unwrap()[0].to_string(), "0");
        assert_eq!(all.get("PARENT_COUNT").unwrap()[0].to_string(), "0");
        assert_eq!(
            all.get("LEVEL_UNIQUE_NAME").unwrap()[0].to_string(),
            "[Customer Alias].[(All)]"
        );

        let country = rowset
            .rows
            .iter()
            .find(|row| {
                row.get("MEMBER_UNIQUE_NAME").unwrap()[0].to_string() == "[Customers].[A & B]"
            })
            .unwrap();
        assert_eq!(country.get("MEMBER_NAME").unwrap()[0].to_string(), "A & B");
        assert_eq!(
            country.get("MEMBER_CAPTION").unwrap()[0].to_string(),
            "A & B"
        );
        assert_eq!(
            country.get("DIMENSION_UNIQUE_NAME").unwrap()[0].to_string(),
            "[Customer Alias]"
        );
        assert_eq!(
            country.get("HIERARCHY_UNIQUE_NAME").unwrap()[0].to_string(),
            "[Customer Alias]"
        );
        assert_eq!(
            country.get("LEVEL_UNIQUE_NAME").unwrap()[0].to_string(),
            "[Customer Alias].[Country]"
        );
        assert_eq!(country.get("LEVEL_NUMBER").unwrap()[0].to_string(), "1");
        assert_eq!(
            country.get("PARENT_UNIQUE_NAME").unwrap()[0].to_string(),
            "[Customer Alias].[All Customers]"
        );

        let city = rowset
            .rows
            .iter()
            .find(|row| row.get("MEMBER_CAPTION").unwrap()[0].to_string() == "X <City>")
            .unwrap();
        assert_eq!(city.get("LEVEL_NUMBER").unwrap()[0].to_string(), "2");
        assert_eq!(
            city.get("CHILDREN_CARDINALITY").unwrap()[0].to_string(),
            "0"
        );
        assert_eq!(
            city.get("PARENT_UNIQUE_NAME").unwrap()[0].to_string(),
            "[Customers].[A & B]"
        );
    }

    #[test]
    fn member_rows_apply_unique_name_restrictions() {
        let schema = schema();
        let rowset = sample_members_rowset(&schema);
        for (column, value, expected) in [
            ("DIMENSION_UNIQUE_NAME", "[Customer Alias]", 4),
            ("HIERARCHY_UNIQUE_NAME", "[Customer Alias]", 4),
            ("LEVEL_UNIQUE_NAME", "[Customer Alias].[Country]", 2),
            ("MEMBER_UNIQUE_NAME", "[Customers].[C]", 1),
        ] {
            let restrictions = BTreeMap::from([(column.into(), vec![value.into()])]);
            assert_eq!(
                apply_restrictions(rowset.clone(), &restrictions).rows.len(),
                expected
            );
        }
    }

    #[test]
    fn member_request_rejects_missing_unknown_and_tree_op_restrictions() {
        let mut request = request("MDSCHEMA_MEMBERS");
        assert!(matches!(
            validate_member_restrictions(&request),
            Err(Error::Validation(_))
        ));
        request
            .restrictions
            .insert("CUBE_NAME".into(), vec!["Sales".into()]);
        assert_eq!(
            validate_member_restrictions(&request).unwrap().cube_name,
            "Sales"
        );

        request
            .restrictions
            .insert("UNKNOWN_RESTRICTION".into(), vec!["x".into()]);
        assert!(matches!(
            validate_member_restrictions(&request),
            Err(Error::Unsupported(_))
        ));
        request.restrictions.remove("UNKNOWN_RESTRICTION");
        request
            .restrictions
            .insert("TREE_OP".into(), vec!["1".into()]);
        assert!(matches!(
            validate_member_restrictions(&request),
            Err(Error::Unsupported(_))
        ));
    }

    #[tokio::test]
    async fn functions_handle_applies_name_and_origin_restrictions() {
        let engine = SchemaEngine { schema: schema() };
        let response = handle(
            &metadata_soap(
                "mdschema_functions",
                "<FUNCTION_NAME>TopCount</FUNCTION_NAME><ORIGIN>1</ORIGIN>",
            ),
            &engine,
        )
        .await;
        assert!(!response.contains("SOAP-ENV:Fault"), "{response}");
        assert_eq!(row_bodies(&response).len(), 1, "{response}");
        assert!(response.contains("<FUNCTION_NAME>TopCount</FUNCTION_NAME>"));
        assert!(!response.contains("<FUNCTION_NAME>BottomCount</FUNCTION_NAME>"));

        let response = handle(&metadata_soap("MDSCHEMA_FUNCTIONS", ""), &engine).await;
        for function in [
            "CoalesceEmpty",
            "Descendants",
            "Aggregate",
            "Sum",
            "Avg",
            "Count",
            "Min",
            "Max",
            "Median",
            "Variance",
            "VarianceP",
            "PeriodsToDate",
            "YTD",
            "QTD",
            "MTD",
            "OpeningPeriod",
            "ClosingPeriod",
            "Cousin",
            "Parent",
            "PrevMember",
            "NextMember",
            "Lag",
            "Lead",
        ] {
            assert!(
                response.contains(&format!("<FUNCTION_NAME>{function}</FUNCTION_NAME>")),
                "missing {function}"
            );
        }
    }

    #[tokio::test]
    async fn properties_handle_exposes_intrinsic_member_and_cell_properties() {
        let engine = SchemaEngine { schema: schema() };
        let response = handle(
            &metadata_soap(
                "MDSCHEMA_PROPERTIES",
                "<CUBE_NAME>Sales</CUBE_NAME><PROPERTY_TYPE>1</PROPERTY_TYPE><PROPERTY_NAME>MEMBER_UNIQUE_NAME</PROPERTY_NAME>",
            ),
            &engine,
        )
        .await;
        assert!(!response.contains("SOAP-ENV:Fault"), "{response}");
        assert_eq!(row_bodies(&response).len(), 3, "{response}");
        assert!(response.contains("<PROPERTY_ORIGIN>2</PROPERTY_ORIGIN>"));

        let response = handle(
            &metadata_soap(
                "MDSCHEMA_PROPERTIES",
                "<CUBE_NAME>Sales</CUBE_NAME><PROPERTY_TYPE>2</PROPERTY_TYPE><PROPERTY_NAME>VALUE</PROPERTY_NAME>",
            ),
            &engine,
        )
        .await;
        assert!(!response.contains("SOAP-ENV:Fault"), "{response}");
        assert_eq!(row_bodies(&response).len(), 1, "{response}");
        assert!(response.contains("<PROPERTY_TYPE>2</PROPERTY_TYPE>"));
        assert!(response.contains("<DATA_TYPE>12</DATA_TYPE>"));
    }

    #[tokio::test]
    async fn levels_handle_publishes_synthetic_all_level() {
        let engine = SchemaEngine { schema: schema() };
        let response = handle(
            &metadata_soap(
                "MDSCHEMA_LEVELS",
                "<CUBE_NAME>Sales</CUBE_NAME><LEVEL_NAME>(All)</LEVEL_NAME>",
            ),
            &engine,
        )
        .await;
        assert!(!response.contains("SOAP-ENV:Fault"), "{response}");
        assert_eq!(row_bodies(&response).len(), 1, "{response}");
        assert!(
            response.contains("<LEVEL_UNIQUE_NAME>[Customer Alias].[(All)]</LEVEL_UNIQUE_NAME>")
        );
        assert!(response.contains("<LEVEL_NUMBER>0</LEVEL_NUMBER>"));
        assert!(response.contains("<LEVEL_CARDINALITY>1</LEVEL_CARDINALITY>"));
        assert!(response.contains("<LEVEL_TYPE>1</LEVEL_TYPE>"));
    }

    #[test]
    fn excel_2000_catalog_response_matches_original_golden_xml() {
        let schema = Schema::parse(
            r#"<Schema name="FoodMart" defaultRole="Administrator,California manager,No HR Cube">
              <Cube name="Sales"><Table name="sales_fact"/>
                <Measure name="Unit Sales" column="unit_sales" aggregator="sum"/>
              </Cube>
            </Schema>"#,
        )
        .unwrap();
        let actual =
            serialize_discover_response(&discover_catalogs(&schema), crate::Content::SchemaData)
                .unwrap();
        let expected = r#"<cxmla:DiscoverResponse xmlns:cxmla="urn:schemas-microsoft-com:xml-analysis">
            <cxmla:return>
                <root xmlns="urn:schemas-microsoft-com:xml-analysis:rowset" xmlns:EX="urn:schemas-microsoft-com:xml-analysis:exception" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
                    <xsd:schema elementFormDefault="qualified" targetNamespace="urn:schemas-microsoft-com:xml-analysis:rowset" xmlns="urn:schemas-microsoft-com:xml-analysis:rowset" xmlns:sql="urn:schemas-microsoft-com:xml-sql" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
                        <xsd:element name="root">
                            <xsd:complexType><xsd:sequence>
                                <xsd:element maxOccurs="unbounded" minOccurs="0" name="row" type="row"/>
                            </xsd:sequence></xsd:complexType>
                        </xsd:element>
                        <xsd:simpleType name="uuid">
                            <xsd:restriction base="xsd:string">
                                <xsd:pattern value="[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}"/>
                            </xsd:restriction>
                        </xsd:simpleType>
                        <xsd:complexType name="row"><xsd:sequence>
                            <xsd:element name="CATALOG_NAME" sql:field="CATALOG_NAME" type="xsd:string"/>
                            <xsd:element name="DESCRIPTION" sql:field="DESCRIPTION" type="xsd:string"/>
                            <xsd:element name="ROLES" sql:field="ROLES" type="xsd:string"/>
                            <xsd:element minOccurs="0" name="DATE_MODIFIED" sql:field="DATE_MODIFIED" type="xsd:dateTime"/>
                        </xsd:sequence></xsd:complexType>
                    </xsd:schema>
                    <row>
                        <CATALOG_NAME>FoodMart</CATALOG_NAME>
                        <DESCRIPTION>No description available</DESCRIPTION>
                        <ROLES>Administrator,California manager,No HR Cube</ROLES>
                    </row>
                </root>
            </cxmla:return>
        </cxmla:DiscoverResponse>"#;
        assert_canonical_eq(&actual, expected);
    }
}
