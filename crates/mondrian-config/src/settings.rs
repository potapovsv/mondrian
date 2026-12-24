use crate::definition::java_property_line;
use crate::properties::{parse_java_properties, parse_java_properties_str};
use crate::{
    ConfigDiagnostic, ConfigError, DiagnosticKind, PropertyDefinition, PropertyDefinitions,
    PropertyValue, ValueSource,
};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Clone)]
pub struct MondrianSettings {
    definitions: PropertyDefinitions,
    values: BTreeMap<String, PropertyValue>,
    unknown: BTreeMap<String, String>,
    diagnostics: Vec<ConfigDiagnostic>,
}

impl MondrianSettings {
    pub fn new(definitions: PropertyDefinitions) -> Self {
        let values = definitions
            .iter()
            .filter_map(|definition| {
                definition
                    .default
                    .as_ref()
                    .map(|default| (definition.path.clone(), default.clone()))
            })
            .collect();
        Self {
            definitions,
            values,
            unknown: BTreeMap::new(),
            diagnostics: Vec::new(),
        }
    }

    pub fn mondrian() -> Result<Self, ConfigError> {
        PropertyDefinitions::builtin().map(Self::new)
    }

    pub fn definitions(&self) -> &PropertyDefinitions {
        &self.definitions
    }

    pub fn diagnostics(&self) -> &[ConfigDiagnostic] {
        &self.diagnostics
    }

    pub fn unknown(&self) -> &BTreeMap<String, String> {
        &self.unknown
    }

    pub fn apply_properties(&mut self, input: &str) {
        let parsed = parse_java_properties_str(input);
        self.apply_parsed(parsed.values, ValueSource::Properties);
        self.diagnostics
            .extend(parsed.diagnostics.into_iter().map(|mut diagnostic| {
                diagnostic.source = Some(ValueSource::Properties);
                diagnostic
            }));
    }

    pub fn apply_properties_bytes(&mut self, input: &[u8]) {
        let parsed = parse_java_properties(input);
        self.apply_parsed(parsed.values, ValueSource::Properties);
        self.diagnostics
            .extend(parsed.diagnostics.into_iter().map(|mut diagnostic| {
                diagnostic.source = Some(ValueSource::Properties);
                diagnostic
            }));
    }

    pub fn apply_overrides<I, K, V>(&mut self, overrides: I)
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        for (path, value) in overrides {
            self.set(path.as_ref(), value.as_ref(), ValueSource::Override);
        }
    }

    pub fn apply_env<I, K, V>(&mut self, variables: I)
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        for (name, value) in variables {
            let name = name.as_ref();
            if let Some(definition) = self.definition_for_env(name) {
                let path = definition.path.clone();
                self.set(&path, value.as_ref(), ValueSource::Environment);
            } else if name.starts_with("mondrian.") || name.starts_with("MONDRAIN_") {
                self.unknown
                    .insert(name.to_owned(), value.as_ref().to_owned());
                self.diagnostics.push(ConfigDiagnostic {
                    kind: DiagnosticKind::UnknownProperty,
                    source: Some(ValueSource::Environment),
                    path: Some(name.to_owned()),
                    line: None,
                    message: "unknown environment property".to_owned(),
                });
            }
        }
    }

    pub fn apply_process_env(&mut self) {
        self.apply_env(std::env::vars());
    }

    pub fn value(&self, path: &str) -> Result<Option<&PropertyValue>, ConfigError> {
        let definition = self
            .definitions
            .by_path(path)
            .ok_or_else(|| ConfigError::UnknownProperty(path.to_owned()))?;
        Ok(self.values.get(&definition.path))
    }

    pub fn get_string(&self, path: &str) -> Result<Option<&str>, ConfigError> {
        match self.value(path)? {
            Some(PropertyValue::String(value)) => Ok(Some(value)),
            Some(value) => Err(type_mismatch(path, "String", value)),
            None => Ok(None),
        }
    }

    pub fn get_i32(&self, path: &str) -> Result<Option<i32>, ConfigError> {
        match self.value(path)? {
            Some(PropertyValue::Integer(value)) => Ok(Some(*value)),
            Some(value) => Err(type_mismatch(path, "int", value)),
            None => Ok(None),
        }
    }

    pub fn get_f64(&self, path: &str) -> Result<Option<f64>, ConfigError> {
        match self.value(path)? {
            Some(PropertyValue::Double(value)) => Ok(Some(*value)),
            Some(value) => Err(type_mismatch(path, "double", value)),
            None => Ok(None),
        }
    }

    pub fn get_bool(&self, path: &str) -> Result<Option<bool>, ConfigError> {
        match self.value(path)? {
            Some(PropertyValue::Boolean(value)) => Ok(Some(*value)),
            Some(value) => Err(type_mismatch(path, "boolean", value)),
            None => Ok(None),
        }
    }

    pub fn redacted_values(&self) -> BTreeMap<String, String> {
        self.values
            .iter()
            .map(|(path, value)| {
                let value = if is_sensitive_path(path) {
                    "<redacted>".to_owned()
                } else {
                    value.to_java_string()
                };
                (path.clone(), value)
            })
            .chain(self.unknown.iter().map(|(path, value)| {
                let value = if is_sensitive_path(path) {
                    "<redacted>".to_owned()
                } else {
                    value.clone()
                };
                (path.clone(), value)
            }))
            .collect()
    }

    pub fn to_java_properties(&self) -> String {
        let mut output = String::new();
        for (path, value) in &self.values {
            output.push_str(&java_property_line(path, &value.to_java_string()));
            output.push('\n');
        }
        for (path, value) in &self.unknown {
            output.push_str(&java_property_line(path, value));
            output.push('\n');
        }
        output
    }

    pub fn query(&self) -> QuerySettings<'_> {
        QuerySettings(self)
    }

    pub fn cell(&self) -> CellSettings<'_> {
        CellSettings(self)
    }

    pub fn cache(&self) -> CacheSettings<'_> {
        CacheSettings(self)
    }

    pub fn native(&self) -> NativeSettings<'_> {
        NativeSettings(self)
    }

    pub fn sql(&self) -> SqlSettings<'_> {
        SqlSettings(self)
    }

    pub fn foodmart(&self) -> FoodMartSettings<'_> {
        FoodMartSettings(self)
    }

    fn apply_parsed(&mut self, values: BTreeMap<String, String>, source: ValueSource) {
        for (path, value) in values {
            self.set(&path, &value, source);
        }
    }

    fn set(&mut self, path: &str, value: &str, source: ValueSource) {
        let Some(definition) = self.definition(path) else {
            self.unknown.insert(path.to_owned(), value.to_owned());
            self.diagnostics.push(ConfigDiagnostic {
                kind: DiagnosticKind::UnknownProperty,
                source: Some(source),
                path: Some(path.to_owned()),
                line: None,
                message: "unknown Mondrian property".to_owned(),
            });
            return;
        };
        let canonical_path = definition.path.clone();
        match definition.parse_value(value) {
            Ok(value) => {
                self.values.insert(canonical_path, value);
            }
            Err(message) => self.diagnostics.push(ConfigDiagnostic {
                kind: DiagnosticKind::InvalidValue,
                source: Some(source),
                path: Some(canonical_path),
                line: None,
                message,
            }),
        }
    }

    fn definition(&self, path: &str) -> Option<&PropertyDefinition> {
        self.definitions
            .by_path(path)
            .or_else(|| self.definitions.by_name(path))
    }

    fn definition_for_env(&self, name: &str) -> Option<&PropertyDefinition> {
        self.definition(name).or_else(|| {
            self.definitions.iter().find(|definition| {
                env_name(&definition.path) == name || env_name(&definition.name) == name
            })
        })
    }

    fn required_string(&self, path: &str) -> Result<&str, ConfigError> {
        self.get_string(path)?
            .ok_or_else(|| ConfigError::MissingValue {
                path: path.to_owned(),
            })
    }

    fn required_i32(&self, path: &str) -> Result<i32, ConfigError> {
        self.get_i32(path)?
            .ok_or_else(|| ConfigError::MissingValue {
                path: path.to_owned(),
            })
    }

    fn required_f64(&self, path: &str) -> Result<f64, ConfigError> {
        self.get_f64(path)?
            .ok_or_else(|| ConfigError::MissingValue {
                path: path.to_owned(),
            })
    }

    fn required_bool(&self, path: &str) -> Result<bool, ConfigError> {
        self.get_bool(path)?
            .ok_or_else(|| ConfigError::MissingValue {
                path: path.to_owned(),
            })
    }
}

impl Default for MondrianSettings {
    fn default() -> Self {
        Self::mondrian().expect("bundled Mondrian property definitions are valid")
    }
}

impl fmt::Debug for MondrianSettings {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MondrianSettings")
            .field("values", &self.redacted_values())
            .field("diagnostics", &self.diagnostics)
            .finish()
    }
}

pub fn env_name(path: &str) -> String {
    path.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

pub(crate) fn is_sensitive_path(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    [
        "password",
        "passwd",
        "pwd",
        "secret",
        "jdbcurl",
        "databaseurl",
        "connectstring",
    ]
    .iter()
    .any(|needle| path.contains(needle))
}

fn type_mismatch(path: &str, expected: &'static str, value: &PropertyValue) -> ConfigError {
    ConfigError::TypeMismatch {
        path: path.to_owned(),
        expected,
        actual: value.type_name(),
    }
}

macro_rules! settings_view {
    ($name:ident) => {
        #[derive(Clone, Copy)]
        pub struct $name<'a>(&'a MondrianSettings);
    };
}

settings_view!(QuerySettings);
settings_view!(CellSettings);
settings_view!(CacheSettings);
settings_view!(NativeSettings);
settings_view!(SqlSettings);
settings_view!(FoodMartSettings);

impl<'a> QuerySettings<'a> {
    pub fn limit(self) -> Result<i32, ConfigError> {
        self.0.required_i32("mondrian.query.limit")
    }
    pub fn result_limit(self) -> Result<i32, ConfigError> {
        self.0.required_i32("mondrian.result.limit")
    }
    pub fn timeout_seconds(self) -> Result<i32, ConfigError> {
        self.0.required_i32("mondrian.rolap.queryTimeout")
    }
    pub fn iteration_limit(self) -> Result<i32, ConfigError> {
        self.0.required_i32("mondrian.rolap.iterationLimit")
    }
    pub fn high_cardinality_chunk_size(self) -> Result<i32, ConfigError> {
        self.0.required_i32("mondrian.result.highCardChunkSize")
    }
    pub fn max_eval_depth(self) -> Result<i32, ConfigError> {
        self.0.required_i32("mondrian.rolap.evaluate.MaxEvalDepth")
    }
}

impl<'a> CellSettings<'a> {
    pub fn batch_size(self) -> Result<i32, ConfigError> {
        self.0.required_i32("mondrian.rolap.cellBatchSize")
    }
    pub fn sparse_segment_count_threshold(self) -> Result<i32, ConfigError> {
        self.0
            .required_i32("mondrian.rolap.SparseSegmentValueThreshold")
    }
    pub fn sparse_segment_density_threshold(self) -> Result<f64, ConfigError> {
        self.0
            .required_f64("mondrian.rolap.SparseSegmentDensityThreshold")
    }
    pub fn enable_in_memory_rollup(self) -> Result<bool, ConfigError> {
        self.0.required_bool("mondrian.rolap.EnableInMemoryRollup")
    }
}

impl<'a> CacheSettings<'a> {
    pub fn disable_caching(self) -> Result<bool, ConfigError> {
        self.0.required_bool("mondrian.rolap.star.disableCaching")
    }
    pub fn disable_local_segment_cache(self) -> Result<bool, ConfigError> {
        self.0
            .required_bool("mondrian.rolap.star.disableLocalSegmentCache")
    }
    pub fn enable_expression_cache(self) -> Result<bool, ConfigError> {
        self.0.required_bool("mondrian.expCache.enable")
    }
    pub fn enable_rolap_cube_member_cache(self) -> Result<bool, ConfigError> {
        self.0
            .required_bool("mondrian.rolap.EnableRolapCubeMemberCache")
    }
    pub fn segment_cache(self) -> Result<Option<&'a str>, ConfigError> {
        self.0.get_string("mondrian.rolap.SegmentCache")
    }
    pub fn max_sql_threads(self) -> Result<i32, ConfigError> {
        self.0.required_i32("mondrian.rolap.maxSqlThreads")
    }
    pub fn max_cache_threads(self) -> Result<i32, ConfigError> {
        self.0.required_i32("mondrian.rolap.maxCacheThreads")
    }
}

impl<'a> NativeSettings<'a> {
    pub fn crossjoin(self) -> Result<bool, ConfigError> {
        self.0.required_bool("mondrian.native.crossjoin.enable")
    }
    pub fn topcount(self) -> Result<bool, ConfigError> {
        self.0.required_bool("mondrian.native.topcount.enable")
    }
    pub fn filter(self) -> Result<bool, ConfigError> {
        self.0.required_bool("mondrian.native.filter.enable")
    }
    pub fn nonempty(self) -> Result<bool, ConfigError> {
        self.0.required_bool("mondrian.native.nonempty.enable")
    }
    pub fn expand_non_native(self) -> Result<bool, ConfigError> {
        self.0.required_bool("mondrian.native.ExpandNonNative")
    }
    pub fn unsupported_alert(self) -> Result<&'a str, ConfigError> {
        self.0.required_string("mondrian.native.unsupported.alert")
    }
    pub fn nativize_min_threshold(self) -> Result<i32, ConfigError> {
        self.0.required_i32("mondrian.native.NativizeMinThreshold")
    }
    pub fn nativize_max_results(self) -> Result<i32, ConfigError> {
        self.0.required_i32("mondrian.native.NativizeMaxResults")
    }
}

impl<'a> SqlSettings<'a> {
    pub fn generate_formatted_sql(self) -> Result<bool, ConfigError> {
        self.0
            .required_bool("mondrian.rolap.generate.formatted.sql")
    }
    pub fn generate_aggregate_sql(self) -> Result<bool, ConfigError> {
        self.0
            .required_bool("mondrian.rolap.aggregates.generateSql")
    }
    pub fn use_aggregates(self) -> Result<bool, ConfigError> {
        self.0.required_bool("mondrian.rolap.aggregates.Use")
    }
    pub fn read_aggregates(self) -> Result<bool, ConfigError> {
        self.0.required_bool("mondrian.rolap.aggregates.Read")
    }
    pub fn choose_aggregate_by_volume(self) -> Result<bool, ConfigError> {
        self.0
            .required_bool("mondrian.rolap.aggregates.ChooseByVolume")
    }
    pub fn optimize_predicates(self) -> Result<bool, ConfigError> {
        self.0
            .required_bool("mondrian.rolap.aggregates.optimizePredicates")
    }
    pub fn enable_grouping_sets(self) -> Result<bool, ConfigError> {
        self.0.required_bool("mondrian.rolap.groupingsets.enable")
    }
    pub fn max_constraints(self) -> Result<i32, ConfigError> {
        self.0.required_i32("mondrian.rolap.maxConstraints")
    }
}

impl<'a> FoodMartSettings<'a> {
    pub fn jdbc_url(self) -> Result<&'a str, ConfigError> {
        self.0.required_string("mondrian.foodmart.jdbcURL")
    }
    pub fn jdbc_user(self) -> Result<Option<&'a str>, ConfigError> {
        self.0.get_string("mondrian.foodmart.jdbcUser")
    }
    pub fn jdbc_password(self) -> Result<Option<&'a str>, ConfigError> {
        self.0.get_string("mondrian.foodmart.jdbcPassword")
    }
    pub fn jdbc_drivers(self) -> Result<&'a str, ConfigError> {
        self.0.required_string("mondrian.jdbcDrivers")
    }
    pub fn query_file_pattern(self) -> Result<Option<&'a str>, ConfigError> {
        self.0.get_string("mondrian.test.QueryFilePattern")
    }
    pub fn query_file_directory(self) -> Result<Option<&'a str>, ConfigError> {
        self.0.get_string("mondrian.test.QueryFileDirectory")
    }
    pub fn test_connect_string(self) -> Result<Option<&'a str>, ConfigError> {
        self.0.get_string("mondrian.test.connectString")
    }
}
