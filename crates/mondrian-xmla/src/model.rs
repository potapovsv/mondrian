use crate::XmlaError;
use mondrian::{QueryResult, ScalarValue};
use std::collections::BTreeMap;
use std::fmt;
use std::ops::Deref;
use std::str::FromStr;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Content {
    None,
    Schema,
    Data,
    #[default]
    SchemaData,
    DataOmitDefaultSlicer,
    DataIncludeDefaultSlicer,
}

impl Content {
    pub fn includes_schema(self) -> bool {
        matches!(self, Self::Schema | Self::SchemaData)
    }

    pub fn includes_data(self) -> bool {
        matches!(
            self,
            Self::Data
                | Self::SchemaData
                | Self::DataOmitDefaultSlicer
                | Self::DataIncludeDefaultSlicer
        )
    }
}

impl FromStr for Content {
    type Err = XmlaError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "None" => Ok(Self::None),
            "Schema" => Ok(Self::Schema),
            "Data" => Ok(Self::Data),
            "SchemaData" | "Default" | "Full" => Ok(Self::SchemaData),
            "DataOmitDefaultSlicer" => Ok(Self::DataOmitDefaultSlicer),
            "DataIncludeDefaultSlicer" => Ok(Self::DataIncludeDefaultSlicer),
            _ => Err(XmlaError::invalid_property(
                "Content",
                value,
                "expected None, Schema, Data, SchemaData, DataOmitDefaultSlicer, or DataIncludeDefaultSlicer",
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Format {
    Tabular,
    Multidimensional,
    #[default]
    Native,
}

impl FromStr for Format {
    type Err = XmlaError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "Tabular" => Ok(Self::Tabular),
            "Multidimensional" => Ok(Self::Multidimensional),
            "Native" => Ok(Self::Native),
            _ => Err(XmlaError::invalid_property(
                "Format",
                value,
                "expected Tabular, Multidimensional, or Native",
            )),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PropertyList(BTreeMap<String, String>);

impl PropertyList {
    pub fn content(&self) -> Result<Content, XmlaError> {
        self.get("Content")
            .map_or(Ok(Content::SchemaData), |value| value.parse())
    }

    pub fn format(&self) -> Result<Format, XmlaError> {
        self.get("Format")
            .map_or(Ok(Format::Native), |value| value.parse())
    }

    pub fn discover_format(&self) -> Result<Format, XmlaError> {
        self.get("Format")
            .map_or(Ok(Format::Tabular), |value| value.parse())
    }

    pub fn catalog(&self) -> Option<&str> {
        self.get("Catalog").map(String::as_str)
    }

    pub fn locale_identifier(&self) -> Option<&str> {
        self.get("LocaleIdentifier").map(String::as_str)
    }

    pub(crate) fn insert(&mut self, name: String, value: String) {
        self.0.insert(name, value);
    }

    pub fn into_inner(self) -> BTreeMap<String, String> {
        self.0
    }
}

impl Deref for PropertyList {
    type Target = BTreeMap<String, String>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<BTreeMap<String, String>> for PropertyList {
    fn from(values: BTreeMap<String, String>) -> Self {
        Self(values)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionAction {
    Begin,
    Continue,
    End,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionHeader {
    pub action: SessionAction,
    pub id: Option<String>,
}

#[derive(Clone, Default, Eq, PartialEq)]
pub struct RequestContext {
    pub session: Option<SessionHeader>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub role_name: Option<String>,
    pub authenticated_user: Option<String>,
    pub authenticated_user_groups: Vec<String>,
}

impl fmt::Debug for RequestContext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RequestContext")
            .field("session", &self.session)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("role_name", &self.role_name)
            .field("authenticated_user", &self.authenticated_user)
            .field("authenticated_user_groups", &self.authenticated_user_groups)
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiscoverRequest {
    pub request_type: String,
    pub restrictions: BTreeMap<String, Vec<String>>,
    pub properties: PropertyList,
    pub context: RequestContext,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AlterCommand {
    pub database_id: Option<String>,
    pub object_definition: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExecuteCommand {
    Statement(String),
    Cancel,
    Alter(AlterCommand),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecuteRequest {
    pub command: ExecuteCommand,
    pub properties: PropertyList,
    pub parameters: BTreeMap<String, String>,
    pub context: RequestContext,
}

impl ExecuteRequest {
    pub fn statement(&self) -> Option<&str> {
        match &self.command {
            ExecuteCommand::Statement(statement) => Some(statement),
            ExecuteCommand::Cancel | ExecuteCommand::Alter(_) => None,
        }
    }

    pub fn is_drill_through(&self) -> bool {
        self.statement()
            .is_some_and(|statement| statement.to_uppercase().contains("DRILLTHROUGH"))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum XmlaRequest {
    Discover(DiscoverRequest),
    Execute(ExecuteRequest),
}

impl XmlaRequest {
    pub fn context(&self) -> &RequestContext {
        match self {
            Self::Discover(request) => &request.context,
            Self::Execute(request) => &request.context,
        }
    }

    pub(crate) fn context_mut(&mut self) -> &mut RequestContext {
        match self {
            Self::Discover(request) => &mut request.context,
            Self::Execute(request) => &mut request.context,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ColumnType {
    String,
    Boolean,
    Integer,
    UnsignedInteger,
    Short,
    UnsignedShort,
    Long,
    UnsignedLong,
    Double,
    Decimal,
    DateTime,
    Uuid,
}

impl ColumnType {
    pub fn xsd_name(self) -> &'static str {
        match self {
            Self::String => "xsd:string",
            Self::Boolean => "xsd:boolean",
            Self::Integer => "xsd:int",
            Self::UnsignedInteger => "xsd:unsignedInt",
            Self::Short => "xsd:short",
            Self::UnsignedShort => "xsd:unsignedShort",
            Self::Long => "xsd:long",
            Self::UnsignedLong => "xsd:unsignedLong",
            Self::Double => "xsd:double",
            Self::Decimal => "xsd:decimal",
            Self::DateTime => "xsd:dateTime",
            Self::Uuid => "uuid",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Column {
    pub name: String,
    pub data_type: ColumnType,
    pub nullable: bool,
    pub repeated: bool,
}

impl Column {
    pub fn new(name: impl Into<String>, data_type: ColumnType) -> Self {
        Self {
            name: name.into(),
            data_type,
            nullable: false,
            repeated: false,
        }
    }

    pub fn nullable(mut self, nullable: bool) -> Self {
        self.nullable = nullable;
        self
    }

    pub fn repeated(mut self, repeated: bool) -> Self {
        self.repeated = repeated;
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub values: BTreeMap<String, Vec<ScalarValue>>,
}

impl Row {
    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<ScalarValue>) {
        self.values.insert(name.into(), vec![value.into()]);
    }

    pub fn insert_values(
        &mut self,
        name: impl Into<String>,
        values: impl IntoIterator<Item = ScalarValue>,
    ) {
        self.values
            .insert(name.into(), values.into_iter().collect());
    }

    pub fn get(&self, name: &str) -> Option<&[ScalarValue]> {
        self.values.get(name).map(Vec::as_slice)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rowset {
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
}

impl Rowset {
    pub fn new(columns: Vec<Column>) -> Self {
        Self {
            columns,
            rows: Vec::new(),
        }
    }

    pub fn push(&mut self, row: Row) {
        self.rows.push(row);
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MddatasetResult {
    pub result: QueryResult,
    pub cube_name: Option<String>,
    pub cell_properties: Vec<String>,
}

impl MddatasetResult {
    pub fn new(result: QueryResult) -> Self {
        Self {
            result,
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum ExecuteResult {
    Rowset(Rowset),
    Multidimensional(QueryResult),
    Mddataset(MddatasetResult),
    #[default]
    Empty,
}

impl From<QueryResult> for ExecuteResult {
    fn from(result: QueryResult) -> Self {
        Self::Multidimensional(result)
    }
}

impl From<Rowset> for ExecuteResult {
    fn from(result: Rowset) -> Self {
        Self::Rowset(result)
    }
}
