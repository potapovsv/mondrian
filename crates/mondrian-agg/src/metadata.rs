#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ColumnType {
    SmallInt,
    Integer,
    BigInt,
    Decimal,
    Double,
    Boolean,
    String,
    Date,
    Time,
    Timestamp,
    Binary,
    Other,
}

impl ColumnType {
    pub fn is_numeric(self) -> bool {
        matches!(
            self,
            Self::SmallInt | Self::Integer | Self::BigInt | Self::Decimal | Self::Double
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TableColumn {
    pub name: String,
    pub data_type: ColumnType,
    pub nullable: bool,
    pub type_name: Option<String>,
}

impl TableColumn {
    pub fn new(name: impl Into<String>, data_type: ColumnType) -> Self {
        Self {
            name: name.into(),
            data_type,
            nullable: true,
            type_name: None,
        }
    }

    pub fn not_null(mut self) -> Self {
        self.nullable = false;
        self
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TableMetadata {
    pub catalog: Option<String>,
    pub schema: Option<String>,
    pub name: String,
    pub columns: Vec<TableColumn>,
    pub approximate_row_count: Option<u64>,
}

impl TableMetadata {
    pub fn new(name: impl Into<String>, columns: Vec<TableColumn>) -> Self {
        Self {
            catalog: None,
            schema: None,
            name: name.into(),
            columns,
            approximate_row_count: None,
        }
    }

    pub fn with_row_count(mut self, row_count: u64) -> Self {
        self.approximate_row_count = Some(row_count);
        self
    }

    pub fn column(&self, name: &str) -> Option<&TableColumn> {
        self.columns
            .iter()
            .find(|column| column.name.eq_ignore_ascii_case(name))
    }
}
