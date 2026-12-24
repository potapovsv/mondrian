use quick_xml::Reader;
use quick_xml::events::Event;
use rust_decimal::Decimal;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use thiserror::Error;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryFixture {
    pub path: Option<PathBuf>,
    pub mdx_query: String,
    pub expected_result: ExpectedResult,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExpectedResult {
    pub slicer: Option<ExpectedAxis>,
    pub columns: Option<ExpectedAxis>,
    pub rows: Option<ExpectedAxis>,
    pub data: Vec<ExpectedRow>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExpectedAxis {
    pub dimensions: Vec<String>,
    pub tuples: Vec<ExpectedTuple>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExpectedTuple {
    pub members: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExpectedRow {
    pub cells: Vec<ExpectedCell>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpectedCell {
    pub value: CanonicalValue,
    /// The legacy XML has one cell representation; this preserves its source text.
    pub formatted_value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CanonicalValue {
    Null,
    Number(Decimal),
    String(String),
}

#[derive(Debug, Error)]
pub enum FixtureParseError {
    #[error("XML error: {0}")]
    Xml(String),
    #[error("invalid query fixture: {0}")]
    Structure(String),
}

#[derive(Debug, Error)]
pub enum FixtureLoadError {
    #[error("failed to read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: FixtureParseError,
    },
}

pub fn query_fixture_directory() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mondrian/src/it/resources/queryFiles")
}

pub fn load_query_fixture(path: impl AsRef<Path>) -> Result<QueryFixture, FixtureLoadError> {
    let path = path.as_ref();
    let input = fs::read_to_string(path).map_err(|source| FixtureLoadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut fixture = parse_query_fixture(&input).map_err(|source| FixtureLoadError::Parse {
        path: path.to_path_buf(),
        source,
    })?;
    fixture.path = Some(path.to_path_buf());
    Ok(fixture)
}

pub fn load_query_fixtures() -> Result<Vec<QueryFixture>, FixtureLoadError> {
    load_query_fixtures_from(query_fixture_directory())
}

pub fn load_query_fixtures_from(
    directory: impl AsRef<Path>,
) -> Result<Vec<QueryFixture>, FixtureLoadError> {
    let directory = directory.as_ref();
    let entries = fs::read_dir(directory).map_err(|source| FixtureLoadError::Io {
        path: directory.to_path_buf(),
        source,
    })?;
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| FixtureLoadError::Io {
            path: directory.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("xml"))
        {
            paths.push(path);
        }
    }
    paths.sort();
    paths.into_iter().map(load_query_fixture).collect()
}

pub fn parse_query_fixture(input: &str) -> Result<QueryFixture, FixtureParseError> {
    let root = parse_xml(input)?;
    if root.name != "mdbTest" {
        return Err(structure(format!(
            "expected root <mdbTest>, found <{}>",
            root.name
        )));
    }
    reject_unknown_children(&root, &["mdxQuery", "dataResult"], "mdbTest")?;

    let query = required_child(&root, "mdxQuery", "mdbTest")?;
    let data_result = required_child(&root, "dataResult", "mdbTest")?;
    reject_unknown_children(
        data_result,
        &["slicer", "columns", "rows", "data"],
        "dataResult",
    )?;

    let slicer = optional_child(data_result, "slicer", "dataResult")?
        .map(|element| parse_axis(element, "slicer"))
        .transpose()?;
    let columns = optional_child(data_result, "columns", "dataResult")?
        .map(|element| parse_axis(element, "columns"))
        .transpose()?;
    let rows = optional_child(data_result, "rows", "dataResult")?
        .map(|element| parse_axis(element, "rows"))
        .transpose()?;
    let data = parse_data(required_child(data_result, "data", "dataResult")?)?;
    let expected_result = ExpectedResult {
        slicer,
        columns,
        rows,
        data,
    };
    validate_expected_result(&expected_result)?;

    Ok(QueryFixture {
        path: None,
        mdx_query: decode_mdx_query(element_text(query).trim()),
        expected_result,
    })
}

fn parse_xml(input: &str) -> Result<Element, FixtureParseError> {
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(false);
    let mut stack = Vec::new();
    let mut root = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => {
                stack.push(Element::new(element_name(event.name().as_ref())?));
            }
            Ok(Event::Empty(event)) => {
                let element = Element::new(element_name(event.name().as_ref())?);
                append_element(element, &mut stack, &mut root)?;
            }
            Ok(Event::End(event)) => {
                let element = stack.pop().ok_or_else(|| {
                    structure("unexpected closing XML element without an opening element")
                })?;
                let closing_name = element_name(event.name().as_ref())?;
                if element.name != closing_name {
                    return Err(structure(format!(
                        "closing element </{closing_name}> does not match <{}>",
                        element.name
                    )));
                }
                append_element(element, &mut stack, &mut root)?;
            }
            Ok(Event::Text(event)) => {
                let decoded = event
                    .decode()
                    .map_err(|error| FixtureParseError::Xml(error.to_string()))?;
                let text = quick_xml::escape::unescape(&decoded)
                    .map_err(|error| FixtureParseError::Xml(error.to_string()))?;
                if let Some(parent) = stack.last_mut() {
                    parent.text.push_str(&text);
                } else if !text.trim().is_empty() {
                    return Err(structure("text outside the root element"));
                }
            }
            Ok(Event::CData(event)) => {
                let text = event
                    .decode()
                    .map_err(|error| FixtureParseError::Xml(error.to_string()))?;
                if let Some(parent) = stack.last_mut() {
                    parent.text.push_str(&text);
                } else if !text.trim().is_empty() {
                    return Err(structure("CDATA outside the root element"));
                }
            }
            Ok(Event::GeneralRef(event)) => {
                let reference = event
                    .decode()
                    .map_err(|error| FixtureParseError::Xml(error.to_string()))?;
                let text = quick_xml::escape::unescape(&format!("&{reference};"))
                    .map_err(|error| FixtureParseError::Xml(error.to_string()))?
                    .into_owned();
                if let Some(parent) = stack.last_mut() {
                    parent.text.push_str(&text);
                } else if !text.trim().is_empty() {
                    return Err(structure("entity reference outside the root element"));
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => {
                return Err(FixtureParseError::Xml(format!(
                    "{error} at byte {}",
                    reader.error_position()
                )));
            }
        }
    }

    if !stack.is_empty() {
        return Err(structure("unclosed XML element"));
    }
    root.ok_or_else(|| structure("missing root XML element"))
}

fn parse_axis(element: &Element, path: &str) -> Result<ExpectedAxis, FixtureParseError> {
    reject_unknown_children(element, &["dimensions", "tuples"], path)?;
    let dimensions = match optional_child(element, "dimensions", path)? {
        Some(dimensions) => {
            reject_unknown_children(dimensions, &["dim"], &format!("{path}.dimensions"))?;
            dimensions
                .children
                .iter()
                .map(|dimension| element_text(dimension).trim().to_owned())
                .collect()
        }
        None => Vec::new(),
    };
    let tuples = match optional_child(element, "tuples", path)? {
        Some(tuples) => {
            reject_unknown_children(tuples, &["tuple"], &format!("{path}.tuples"))?;
            tuples
                .children
                .iter()
                .enumerate()
                .map(|(index, tuple)| {
                    let tuple_path = format!("{path}.tuples[{index}]");
                    reject_unknown_children(tuple, &["member"], &tuple_path)?;
                    Ok(ExpectedTuple {
                        members: tuple
                            .children
                            .iter()
                            .map(|member| element_text(member).trim().to_owned())
                            .collect(),
                    })
                })
                .collect::<Result<Vec<_>, FixtureParseError>>()?
        }
        None => Vec::new(),
    };
    for (index, tuple) in tuples.iter().enumerate() {
        if tuple.members.len() != dimensions.len() {
            return Err(structure(format!(
                "{path}.tuples[{index}] has {} members, but the axis declares {} dimensions",
                tuple.members.len(),
                dimensions.len()
            )));
        }
    }
    Ok(ExpectedAxis { dimensions, tuples })
}

fn parse_data(element: &Element) -> Result<Vec<ExpectedRow>, FixtureParseError> {
    reject_unknown_children(element, &["drow"], "data")?;
    element
        .children
        .iter()
        .enumerate()
        .map(|(row_index, row)| {
            let path = format!("data[{row_index}]");
            reject_unknown_children(row, &["cell"], &path)?;
            let cells = row
                .children
                .iter()
                .map(|cell| {
                    let formatted_value = element_text(cell).trim().to_owned();
                    let value = parse_cell_value(&formatted_value);
                    ExpectedCell {
                        value,
                        formatted_value,
                    }
                })
                .collect();
            Ok(ExpectedRow { cells })
        })
        .collect()
}

fn parse_cell_value(text: &str) -> CanonicalValue {
    if text.eq_ignore_ascii_case("#Missing") {
        return CanonicalValue::Null;
    }
    if let Ok(number) = Decimal::from_str(text) {
        return CanonicalValue::Number(number);
    }
    if let Ok(number) = Decimal::from_scientific(text) {
        return CanonicalValue::Number(number);
    }
    CanonicalValue::String(text.to_owned())
}

fn validate_expected_result(expected: &ExpectedResult) -> Result<(), FixtureParseError> {
    if expected.rows.is_some() && expected.columns.is_none() {
        return Err(structure("rows require a columns axis"));
    }
    for (name, axis) in [
        ("slicer", expected.slicer.as_ref()),
        ("columns", expected.columns.as_ref()),
        ("rows", expected.rows.as_ref()),
    ] {
        if let Some(axis) = axis {
            for (index, tuple) in axis.tuples.iter().enumerate() {
                if tuple.members.len() != axis.dimensions.len() {
                    return Err(structure(format!(
                        "{name}.tuples[{index}] has {} members, expected {}",
                        tuple.members.len(),
                        axis.dimensions.len()
                    )));
                }
            }
        }
    }

    let expected_rows = if expected.rows.is_some() || expected.columns.is_none() {
        expected.rows.as_ref().map_or(1, |axis| axis.tuples.len())
    } else {
        1
    };
    if expected.data.len() != expected_rows {
        return Err(structure(format!(
            "data has {} rows, but the axes require {expected_rows}",
            expected.data.len()
        )));
    }
    let expected_columns = expected
        .columns
        .as_ref()
        .map_or(1, |axis| axis.tuples.len());
    for (index, row) in expected.data.iter().enumerate() {
        if row.cells.len() != expected_columns {
            return Err(structure(format!(
                "data[{index}] has {} cells, but the columns axis requires {expected_columns}",
                row.cells.len()
            )));
        }
    }
    Ok(())
}

fn decode_mdx_query(query: &str) -> String {
    query.replace("&lt;", "<").replace("&gt;", ">")
}

fn required_child<'a>(
    element: &'a Element,
    name: &str,
    path: &str,
) -> Result<&'a Element, FixtureParseError> {
    optional_child(element, name, path)?
        .ok_or_else(|| structure(format!("missing <{name}> in <{path}>")))
}

fn optional_child<'a>(
    element: &'a Element,
    name: &str,
    path: &str,
) -> Result<Option<&'a Element>, FixtureParseError> {
    let mut matches = element.children.iter().filter(|child| child.name == name);
    let first = matches.next();
    if matches.next().is_some() {
        return Err(structure(format!("duplicate <{name}> in <{path}>")));
    }
    Ok(first)
}

fn reject_unknown_children(
    element: &Element,
    allowed: &[&str],
    path: &str,
) -> Result<(), FixtureParseError> {
    if let Some(child) = element
        .children
        .iter()
        .find(|child| !allowed.contains(&child.name.as_str()))
    {
        return Err(structure(format!(
            "unexpected element <{}> in <{path}>",
            child.name
        )));
    }
    Ok(())
}

fn element_name(bytes: &[u8]) -> Result<String, FixtureParseError> {
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|error| FixtureParseError::Xml(error.to_string()))
}

fn element_text(element: &Element) -> &str {
    &element.text
}

fn append_element(
    element: Element,
    stack: &mut [Element],
    root: &mut Option<Element>,
) -> Result<(), FixtureParseError> {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(element);
    } else if root.replace(element).is_some() {
        return Err(structure("multiple root XML elements"));
    }
    Ok(())
}

fn structure(message: impl Into<String>) -> FixtureParseError {
    FixtureParseError::Structure(message.into())
}

#[derive(Debug)]
struct Element {
    name: String,
    text: String,
    children: Vec<Element>,
}

impl Element {
    fn new(name: String) -> Self {
        Self {
            name,
            text: String::new(),
            children: Vec::new(),
        }
    }
}
