use mondrian_schema::{Schema, XmlDocument, XmlElement, XmlNode};
use std::path::{Path, PathBuf};
use thiserror::Error;

pub type NodePath = Vec<usize>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StructureNodeKind {
    Cube,
    Dimension,
    Hierarchy,
    Level,
    Measure,
}

impl StructureNodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cube => "Cube",
            Self::Dimension => "Dimension",
            Self::Hierarchy => "Hierarchy",
            Self::Level => "Level",
            Self::Measure => "Measure",
        }
    }

    pub fn from_element_name(name: &str) -> Option<Self> {
        match name {
            "Cube" => Some(Self::Cube),
            "Dimension" => Some(Self::Dimension),
            "Hierarchy" => Some(Self::Hierarchy),
            "Level" => Some(Self::Level),
            "Measure" => Some(Self::Measure),
            _ => None,
        }
    }

    fn default_name(self) -> &'static str {
        match self {
            Self::Cube => "New Cube",
            Self::Dimension => "New Dimension",
            Self::Hierarchy => "New Hierarchy",
            Self::Level => "New Level",
            Self::Measure => "New Measure",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ValidationStatus {
    #[default]
    Empty,
    Valid,
    InvalidXml(String),
    InvalidSchema(String),
}

impl ValidationStatus {
    pub fn is_valid(&self) -> bool {
        matches!(self, Self::Valid)
    }

    pub fn message(&self) -> String {
        match self {
            Self::Empty => "No schema loaded".to_owned(),
            Self::Valid => "XML and schema validation passed".to_owned(),
            Self::InvalidXml(error) => format!("Invalid XML: {error}"),
            Self::InvalidSchema(error) => format!("Schema validation failed: {error}"),
        }
    }
}

#[derive(Debug, Error)]
pub enum WorkbenchError {
    #[error("could not read schema '{}': {source}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not write schema '{}': {source}", path.display())]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("no schema to save")]
    NoSchema,
    #[error("invalid XML: {0}")]
    InvalidXml(String),
    #[error("schema validation failed: {0}")]
    InvalidSchema(String),
    #[error("no file path is set; use Save As")]
    NoFilePath,
    #[error("no well-formed XML document is available")]
    NoDocument,
    #[error("XML element not found at path {0:?}")]
    InvalidNodePath(NodePath),
    #[error("invalid XML attribute name '{0}'")]
    InvalidAttributeName(String),
    #[error("could not edit XML source: {0}")]
    XmlSource(String),
    #[error("cannot add {child} to <{parent}>; expected {expected}")]
    InvalidStructureParent {
        child: &'static str,
        parent: String,
        expected: &'static str,
    },
    #[error("cannot delete the Schema root")]
    CannotDeleteRoot,
    #[error("cannot delete unsupported structure node <{0}>")]
    UnsupportedStructureNode(String),
}

#[derive(Clone, Debug, Default)]
pub struct WorkbenchModel {
    path: Option<PathBuf>,
    xml: String,
    document: Option<XmlDocument>,
    validation: ValidationStatus,
    saved_xml: String,
}

impl WorkbenchModel {
    pub fn from_xml(xml: impl Into<String>) -> Self {
        let xml = xml.into();
        let mut model = Self {
            saved_xml: xml.clone(),
            xml,
            ..Self::default()
        };
        model.reparse();
        model
    }

    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, WorkbenchError> {
        let mut model = Self::default();
        model.open(path)?;
        Ok(model)
    }

    pub fn open(&mut self, path: impl AsRef<Path>) -> Result<(), WorkbenchError> {
        let path = path.as_ref().to_path_buf();
        let xml = std::fs::read_to_string(&path).map_err(|source| WorkbenchError::Read {
            path: path.clone(),
            source,
        })?;
        self.xml = xml;
        self.saved_xml = self.xml.clone();
        self.path = Some(path);
        self.reparse();
        Ok(())
    }

    pub fn save(&mut self) -> Result<(), WorkbenchError> {
        let path = self.path.clone().ok_or(WorkbenchError::NoFilePath)?;
        self.save_as(path)
    }

    pub fn save_as(&mut self, path: impl AsRef<Path>) -> Result<(), WorkbenchError> {
        let path = path.as_ref().to_path_buf();
        self.reparse();
        match &self.validation {
            ValidationStatus::Empty => return Err(WorkbenchError::NoSchema),
            ValidationStatus::InvalidXml(error) => {
                return Err(WorkbenchError::InvalidXml(error.clone()));
            }
            ValidationStatus::InvalidSchema(error) => {
                return Err(WorkbenchError::InvalidSchema(error.clone()));
            }
            ValidationStatus::Valid => {}
        }
        std::fs::write(&path, &self.xml).map_err(|source| WorkbenchError::Write {
            path: path.clone(),
            source,
        })?;
        self.saved_xml = self.xml.clone();
        self.path = Some(path);
        Ok(())
    }

    pub fn set_xml(&mut self, xml: impl Into<String>) {
        self.xml = xml.into();
        self.reparse();
    }

    pub fn validate(&mut self) -> &ValidationStatus {
        self.reparse();
        &self.validation
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn xml(&self) -> &str {
        &self.xml
    }

    pub fn document(&self) -> Option<&XmlDocument> {
        self.document.as_ref()
    }

    pub fn validation(&self) -> &ValidationStatus {
        &self.validation
    }

    pub fn is_dirty(&self) -> bool {
        self.xml != self.saved_xml
    }

    pub fn element(&self, path: &[usize]) -> Option<&XmlElement> {
        let mut element = &self.document.as_ref()?.root;
        for &index in path {
            element = match element.children.get(index) {
                Some(XmlNode::Element(child)) => child,
                _ => return None,
            };
        }
        Some(element)
    }

    pub fn set_attribute(
        &mut self,
        path: &[usize],
        name: &str,
        value: &str,
    ) -> Result<bool, WorkbenchError> {
        if !valid_attribute_name(name) {
            return Err(WorkbenchError::InvalidAttributeName(name.to_owned()));
        }
        let document = self.document.as_ref().ok_or(WorkbenchError::NoDocument)?;
        let element = element_at(&document.root, path)?;
        if element.attr(name) == Some(value) {
            return Ok(false);
        }
        self.xml = edit_attribute_source(&self.xml, path, name, Some(value))?;
        self.reparse();
        Ok(true)
    }

    pub fn remove_attribute(&mut self, path: &[usize], name: &str) -> Result<bool, WorkbenchError> {
        let document = self.document.as_ref().ok_or(WorkbenchError::NoDocument)?;
        let element = element_at(&document.root, path)?;
        if element.attr(name).is_none() {
            return Ok(false);
        }
        self.xml = edit_attribute_source(&self.xml, path, name, None)?;
        self.reparse();
        Ok(true)
    }

    pub fn add_cube(&mut self, parent: &[usize]) -> Result<NodePath, WorkbenchError> {
        self.add_structure_node(parent, StructureNodeKind::Cube)
    }

    pub fn add_dimension(&mut self, parent: &[usize]) -> Result<NodePath, WorkbenchError> {
        self.add_structure_node(parent, StructureNodeKind::Dimension)
    }

    pub fn add_hierarchy(&mut self, parent: &[usize]) -> Result<NodePath, WorkbenchError> {
        self.add_structure_node(parent, StructureNodeKind::Hierarchy)
    }

    pub fn add_level(&mut self, parent: &[usize]) -> Result<NodePath, WorkbenchError> {
        self.add_structure_node(parent, StructureNodeKind::Level)
    }

    pub fn add_measure(&mut self, parent: &[usize]) -> Result<NodePath, WorkbenchError> {
        self.add_structure_node(parent, StructureNodeKind::Measure)
    }

    pub fn delete_node(&mut self, path: &[usize]) -> Result<StructureNodeKind, WorkbenchError> {
        if path.is_empty() {
            return Err(WorkbenchError::CannotDeleteRoot);
        }
        let document = self.document.as_ref().ok_or(WorkbenchError::NoDocument)?;
        let element = element_at(&document.root, path)?;
        let kind = StructureNodeKind::from_element_name(&element.name)
            .ok_or_else(|| WorkbenchError::UnsupportedStructureNode(element.name.clone()))?;
        let source = find_source_element(&self.xml, path)?;
        let removal = element_removal_range(&self.xml, &source);
        let mut updated = self.xml.clone();
        updated.replace_range(removal, "");
        self.xml = updated;
        self.reparse();
        Ok(kind)
    }

    fn add_structure_node(
        &mut self,
        parent: &[usize],
        kind: StructureNodeKind,
    ) -> Result<NodePath, WorkbenchError> {
        let document = self.document.as_ref().ok_or(WorkbenchError::NoDocument)?;
        let parent_element = element_at(&document.root, parent)?;
        validate_structure_parent(parent_element, kind)?;
        let name = unique_child_name(parent_element, kind.default_name());
        self.xml = insert_element_source(&self.xml, parent, kind, &name)?;
        self.reparse();

        let document = self.document.as_ref().ok_or(WorkbenchError::NoDocument)?;
        let parent_element = element_at(&document.root, parent)?;
        parent_element
            .children
            .iter()
            .enumerate()
            .find_map(|(index, node)| match node {
                XmlNode::Element(element)
                    if element.name == kind.as_str()
                        && element.attr("name") == Some(name.as_str()) =>
                {
                    let mut path = parent.to_vec();
                    path.push(index);
                    Some(path)
                }
                _ => None,
            })
            .ok_or_else(|| WorkbenchError::XmlSource("inserted element was not found".into()))
    }

    fn reparse(&mut self) {
        if self.xml.trim().is_empty() {
            self.document = None;
            self.validation = ValidationStatus::Empty;
            return;
        }
        match XmlDocument::parse(&self.xml) {
            Ok(document) => {
                self.document = Some(document);
                self.validation = match Schema::parse(&self.xml) {
                    Ok(_) => ValidationStatus::Valid,
                    Err(error) => ValidationStatus::InvalidSchema(error.to_string()),
                };
            }
            Err(error) => {
                self.document = None;
                self.validation = ValidationStatus::InvalidXml(error.to_string());
            }
        }
    }
}

fn element_at<'a>(root: &'a XmlElement, path: &[usize]) -> Result<&'a XmlElement, WorkbenchError> {
    let mut element = root;
    for &index in path {
        element = match element.children.get(index) {
            Some(XmlNode::Element(child)) => child,
            _ => return Err(WorkbenchError::InvalidNodePath(path.to_vec())),
        };
    }
    Ok(element)
}

struct SourceFrame {
    path: NodePath,
    child_count: usize,
    start_tag: std::ops::Range<usize>,
    name: String,
}

struct SourceElement {
    start_tag: std::ops::Range<usize>,
    end_tag: Option<std::ops::Range<usize>>,
    name: String,
}

struct SourceAttribute {
    name: std::ops::Range<usize>,
    value: std::ops::Range<usize>,
    whole: std::ops::Range<usize>,
    end: usize,
}

struct SourceStartTag {
    name_end: usize,
    attributes: Vec<SourceAttribute>,
}

fn edit_attribute_source(
    xml: &str,
    path: &[usize],
    name: &str,
    value: Option<&str>,
) -> Result<String, WorkbenchError> {
    let source = find_source_element(xml, path)?;
    apply_attribute_source_edit(xml, source.start_tag, name, value)
}

fn find_source_element(xml: &str, path: &[usize]) -> Result<SourceElement, WorkbenchError> {
    let mut reader = quick_xml::Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut stack: Vec<SourceFrame> = Vec::new();

    loop {
        match reader
            .read_event()
            .map_err(|error| WorkbenchError::XmlSource(error.to_string()))?
        {
            quick_xml::events::Event::Start(element) => {
                let element_path = next_element_path(&mut stack);
                let start_tag = source_event_range(xml, reader.get_ref().len(), element.len(), 2)?;
                let name = String::from_utf8(element.name().as_ref().to_vec())
                    .map_err(|error| WorkbenchError::XmlSource(error.to_string()))?;
                stack.push(SourceFrame {
                    path: element_path,
                    child_count: 0,
                    start_tag,
                    name,
                });
            }
            quick_xml::events::Event::Empty(element) => {
                let element_path = next_element_path(&mut stack);
                if element_path == path {
                    let start_tag =
                        source_event_range(xml, reader.get_ref().len(), element.len(), 3)?;
                    let name = String::from_utf8(element.name().as_ref().to_vec())
                        .map_err(|error| WorkbenchError::XmlSource(error.to_string()))?;
                    return Ok(SourceElement {
                        start_tag,
                        end_tag: None,
                        name,
                    });
                }
            }
            quick_xml::events::Event::Text(_)
            | quick_xml::events::Event::CData(_)
            | quick_xml::events::Event::Comment(_) => {
                if let Some(parent) = stack.last_mut() {
                    parent.child_count += 1;
                }
            }
            quick_xml::events::Event::End(element) => {
                let end_tag = source_event_range(xml, reader.get_ref().len(), element.len(), 3)?;
                if let Some(frame) = stack.pop() {
                    if frame.path == path {
                        return Ok(SourceElement {
                            start_tag: frame.start_tag,
                            end_tag: Some(end_tag),
                            name: frame.name,
                        });
                    }
                }
            }
            quick_xml::events::Event::Eof => break,
            _ => {}
        }
    }

    Err(WorkbenchError::InvalidNodePath(path.to_vec()))
}

fn source_event_range(
    xml: &str,
    remaining: usize,
    content_len: usize,
    delimiter_len: usize,
) -> Result<std::ops::Range<usize>, WorkbenchError> {
    let end = xml.len() - remaining;
    let start = end
        .checked_sub(content_len + delimiter_len)
        .ok_or_else(|| WorkbenchError::XmlSource("invalid XML event range".into()))?;
    Ok(start..end)
}

fn next_element_path(stack: &mut [SourceFrame]) -> NodePath {
    let Some(parent) = stack.last_mut() else {
        return Vec::new();
    };
    let mut path = parent.path.clone();
    path.push(parent.child_count);
    parent.child_count += 1;
    path
}

fn insert_element_source(
    xml: &str,
    parent: &[usize],
    kind: StructureNodeKind,
    name: &str,
) -> Result<String, WorkbenchError> {
    let source = find_source_element(xml, parent)?;
    let newline = if xml.contains("\r\n") { "\r\n" } else { "\n" };
    let mut output = xml.to_owned();

    let Some(end_tag) = source.end_tag else {
        let slash = source
            .start_tag
            .end
            .checked_sub(2)
            .ok_or_else(|| WorkbenchError::XmlSource("invalid empty parent element".into()))?;
        if xml.as_bytes().get(slash) != Some(&b'/') {
            return Err(WorkbenchError::XmlSource(
                "empty parent element has no self-closing marker".into(),
            ));
        }
        output.replace_range(slash..slash + 1, ">");
        let child = structure_xml(kind, name, "", newline, false);
        output.insert_str(source.start_tag.end, &format!("{child}</{}>", source.name));
        return Ok(output);
    };

    let line_start = xml[..end_tag.start]
        .rfind('\n')
        .map_or(0, |position| position + 1);
    let closing_indent = &xml[line_start..end_tag.start];
    if is_horizontal_space(closing_indent) {
        let child_indent = format!("{closing_indent}  ");
        let child = structure_xml(kind, name, &child_indent, newline, true);
        output.insert_str(line_start, &format!("{child}{newline}"));
    } else {
        let child = structure_xml(kind, name, "", newline, false);
        output.insert_str(end_tag.start, &child);
    }
    Ok(output)
}

fn element_removal_range(xml: &str, source: &SourceElement) -> std::ops::Range<usize> {
    let start = source.start_tag.start;
    let end = source
        .end_tag
        .as_ref()
        .map_or(source.start_tag.end, |range| range.end);
    let line_start = xml[..start].rfind('\n').map_or(0, |position| position + 1);
    let line_content_end = xml[end..]
        .find('\n')
        .map_or(xml.len(), |position| end + position);
    if is_horizontal_space(&xml[line_start..start])
        && is_horizontal_space(&xml[end..line_content_end])
    {
        let removal_end = if line_content_end < xml.len() {
            line_content_end + 1
        } else {
            line_content_end
        };
        line_start..removal_end
    } else {
        start..end
    }
}

fn is_horizontal_space(value: &str) -> bool {
    value
        .chars()
        .all(|character| matches!(character, ' ' | '\t' | '\r'))
}

fn structure_xml(
    kind: StructureNodeKind,
    name: &str,
    indent: &str,
    newline: &str,
    formatted: bool,
) -> String {
    let name = escape_attribute(name, '"');
    if !formatted {
        return match kind {
            StructureNodeKind::Cube => format!(
                "<Cube name=\"{name}\"><Table name=\"fact\"/><Measure name=\"New Measure\" column=\"value\" aggregator=\"sum\"/></Cube>"
            ),
            StructureNodeKind::Dimension => format!(
                "<Dimension name=\"{name}\"><Hierarchy name=\"New Hierarchy\" hasAll=\"true\"><Level name=\"New Level\" column=\"id\"/></Hierarchy></Dimension>"
            ),
            StructureNodeKind::Hierarchy => format!(
                "<Hierarchy name=\"{name}\" hasAll=\"true\"><Level name=\"New Level\" column=\"id\"/></Hierarchy>"
            ),
            StructureNodeKind::Level => {
                format!("<Level name=\"{name}\" column=\"new_column\"/>")
            }
            StructureNodeKind::Measure => {
                format!("<Measure name=\"{name}\" column=\"new_value\" aggregator=\"sum\"/>")
            }
        };
    }

    let nested = format!("{indent}  ");
    let deepest = format!("{indent}    ");
    match kind {
        StructureNodeKind::Cube => format!(
            "{indent}<Cube name=\"{name}\">{newline}{nested}<Table name=\"fact\"/>{newline}{nested}<Measure name=\"New Measure\" column=\"value\" aggregator=\"sum\"/>{newline}{indent}</Cube>"
        ),
        StructureNodeKind::Dimension => format!(
            "{indent}<Dimension name=\"{name}\">{newline}{nested}<Hierarchy name=\"New Hierarchy\" hasAll=\"true\">{newline}{deepest}<Level name=\"New Level\" column=\"id\"/>{newline}{nested}</Hierarchy>{newline}{indent}</Dimension>"
        ),
        StructureNodeKind::Hierarchy => format!(
            "{indent}<Hierarchy name=\"{name}\" hasAll=\"true\">{newline}{nested}<Level name=\"New Level\" column=\"id\"/>{newline}{indent}</Hierarchy>"
        ),
        StructureNodeKind::Level => {
            format!("{indent}<Level name=\"{name}\" column=\"new_column\"/>")
        }
        StructureNodeKind::Measure => {
            format!("{indent}<Measure name=\"{name}\" column=\"new_value\" aggregator=\"sum\"/>")
        }
    }
}

fn unique_child_name(parent: &XmlElement, base: &str) -> String {
    (1..)
        .map(|index| {
            if index == 1 {
                base.to_owned()
            } else {
                format!("{base} {index}")
            }
        })
        .find(|candidate| {
            !parent.children().any(|child| {
                child
                    .attr("name")
                    .is_some_and(|name| name.eq_ignore_ascii_case(candidate))
            })
        })
        .unwrap_or_else(|| base.to_owned())
}

fn validate_structure_parent(
    parent: &XmlElement,
    kind: StructureNodeKind,
) -> Result<(), WorkbenchError> {
    let expected = match kind {
        StructureNodeKind::Cube if parent.name == "Schema" => return Ok(()),
        StructureNodeKind::Cube => "<Schema>",
        StructureNodeKind::Dimension if matches!(parent.name.as_str(), "Schema" | "Cube") => {
            return Ok(());
        }
        StructureNodeKind::Dimension => "<Schema> or <Cube>",
        StructureNodeKind::Hierarchy if parent.name == "Dimension" => return Ok(()),
        StructureNodeKind::Hierarchy => "<Dimension>",
        StructureNodeKind::Level if parent.name == "Hierarchy" => return Ok(()),
        StructureNodeKind::Level => "<Hierarchy>",
        StructureNodeKind::Measure if parent.name == "Cube" => return Ok(()),
        StructureNodeKind::Measure => "<Cube>",
    };
    Err(WorkbenchError::InvalidStructureParent {
        child: kind.as_str(),
        parent: parent.name.clone(),
        expected,
    })
}

fn apply_attribute_source_edit(
    xml: &str,
    tag_range: std::ops::Range<usize>,
    name: &str,
    value: Option<&str>,
) -> Result<String, WorkbenchError> {
    let tag = parse_start_tag(xml, tag_range)?;
    let attribute = tag
        .attributes
        .iter()
        .find(|attribute| xml.get(attribute.name.clone()) == Some(name));
    let mut output = xml.to_owned();
    match (attribute, value) {
        (Some(attribute), Some(value)) => {
            let quote = xml.as_bytes()[attribute.value.start - 1] as char;
            output.replace_range(attribute.value.clone(), &escape_attribute(value, quote));
        }
        (Some(attribute), None) => {
            output.replace_range(attribute.whole.clone(), "");
        }
        (None, Some(value)) => {
            let position = tag
                .attributes
                .last()
                .map_or(tag.name_end, |attribute| attribute.end);
            output.insert_str(
                position,
                &format!(" {name}=\"{}\"", escape_attribute(value, '"')),
            );
        }
        (None, None) => return Ok(output),
    }
    Ok(output)
}

fn parse_start_tag(
    xml: &str,
    range: std::ops::Range<usize>,
) -> Result<SourceStartTag, WorkbenchError> {
    let bytes = xml.as_bytes();
    let end = range.end.saturating_sub(1);
    let mut cursor = range.start + 1;
    while cursor < end && !is_xml_space(bytes[cursor]) && !matches!(bytes[cursor], b'/' | b'>') {
        cursor += 1;
    }
    let name_end = cursor;
    let mut attributes = Vec::new();

    while cursor < end {
        let leading_space = cursor;
        while cursor < end && is_xml_space(bytes[cursor]) {
            cursor += 1;
        }
        if cursor >= end || matches!(bytes[cursor], b'/' | b'>') {
            break;
        }
        let attribute_name = cursor;
        while cursor < end
            && !is_xml_space(bytes[cursor])
            && !matches!(bytes[cursor], b'=' | b'/' | b'>')
        {
            cursor += 1;
        }
        let attribute_name_end = cursor;
        while cursor < end && is_xml_space(bytes[cursor]) {
            cursor += 1;
        }
        if cursor >= end || bytes[cursor] != b'=' || attribute_name == attribute_name_end {
            return Err(WorkbenchError::XmlSource(format!(
                "expected attribute assignment at byte {cursor}"
            )));
        }
        cursor += 1;
        while cursor < end && is_xml_space(bytes[cursor]) {
            cursor += 1;
        }
        if cursor >= end || !matches!(bytes[cursor], b'\'' | b'"') {
            return Err(WorkbenchError::XmlSource(format!(
                "expected quoted attribute value at byte {cursor}"
            )));
        }
        let quote = bytes[cursor];
        cursor += 1;
        let value_start = cursor;
        while cursor < end && bytes[cursor] != quote {
            cursor += 1;
        }
        if cursor >= end {
            return Err(WorkbenchError::XmlSource(format!(
                "unclosed attribute value at byte {value_start}"
            )));
        }
        let value_end = cursor;
        cursor += 1;
        attributes.push(SourceAttribute {
            name: attribute_name..attribute_name_end,
            value: value_start..value_end,
            whole: leading_space..cursor,
            end: cursor,
        });
    }

    Ok(SourceStartTag {
        name_end,
        attributes,
    })
}

fn is_xml_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

fn escape_attribute(value: &str, quote: char) -> String {
    let escaped = value.replace('&', "&amp;").replace('<', "&lt;");
    match quote {
        '\'' => escaped.replace('\'', "&apos;"),
        '"' => escaped.replace('"', "&quot;"),
        _ => escaped,
    }
}

fn valid_attribute_name(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    (first.is_alphabetic() || matches!(first, '_' | ':'))
        && characters.all(|character| {
            character.is_alphanumeric() || matches!(character, '_' | ':' | '-' | '.')
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    const VALID_SCHEMA: &str = "<Schema name=\"Test\"><Cube name=\"Cube\"><Table name=\"fact\"/><Measure name=\"Measure\" column=\"value\" aggregator=\"sum\"/></Cube></Schema>";

    struct TempPath(PathBuf);

    impl TempPath {
        fn new(test_name: &str) -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            Self(std::env::temp_dir().join(format!(
                "mondrian-workbench-{test_name}-{}-{nonce}.xml",
                std::process::id()
            )))
        }
    }

    impl Drop for TempPath {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn foodmart_path() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("demo")
            .join("FoodMart.xml")
    }

    fn cube_path(model: &WorkbenchModel, name: &str) -> NodePath {
        model
            .document()
            .unwrap()
            .root
            .children
            .iter()
            .enumerate()
            .find_map(|(index, node)| match node {
                XmlNode::Element(element)
                    if element.name == "Cube" && element.attr("name") == Some(name) =>
                {
                    Some(vec![index])
                }
                _ => None,
            })
            .unwrap()
    }

    const STRUCTURE_SOURCE: &str = "<Schema name=\"Structure Test\">\n  <!-- keep schema comment -->\n  <Dimension name=\"Existing Dimension\">\n    <Hierarchy name=\"Existing Hierarchy\" hasAll=\"true\">\n      <Level name=\"Existing Level\" column=\"id\"/>\n    </Hierarchy>\n  </Dimension>\n  <Cube name=\"Existing Cube\">\n    <Table name=\"fact\"/>\n    <!-- keep cube comment -->\n    <Measure name=\"Existing Measure\" column=\"value\" aggregator=\"sum\"/>\n  </Cube>\n</Schema>\n";

    fn child_path(
        model: &WorkbenchModel,
        parent: &[usize],
        element_name: &str,
        name: &str,
    ) -> NodePath {
        let parent_element = model.element(parent).unwrap();
        parent_element
            .children
            .iter()
            .enumerate()
            .find_map(|(index, node)| match node {
                XmlNode::Element(element)
                    if element.name == element_name && element.attr("name") == Some(name) =>
                {
                    let mut path = parent.to_vec();
                    path.push(index);
                    Some(path)
                }
                _ => None,
            })
            .unwrap()
    }

    fn assert_structure_roundtrip(kind: StructureNodeKind, parent: NodePath) {
        let mut model = WorkbenchModel::from_xml(STRUCTURE_SOURCE);
        assert!(model.validation().is_valid());
        let inserted = match kind {
            StructureNodeKind::Cube => model.add_cube(&parent),
            StructureNodeKind::Dimension => model.add_dimension(&parent),
            StructureNodeKind::Hierarchy => model.add_hierarchy(&parent),
            StructureNodeKind::Level => model.add_level(&parent),
            StructureNodeKind::Measure => model.add_measure(&parent),
        }
        .unwrap_or_else(|error| panic!("{error}\n{}", model.xml()));
        assert_eq!(model.element(&inserted).unwrap().name, kind.as_str());
        assert!(model.validation().is_valid());
        assert!(model.is_dirty());
        Schema::parse(model.xml()).unwrap();

        let output = TempPath::new(kind.as_str());
        model.save_as(&output.0).unwrap();
        assert!(!model.is_dirty());
        let mut reopened = WorkbenchModel::from_file(&output.0).unwrap();
        assert!(reopened.validation().is_valid());
        assert_eq!(reopened.element(&inserted).unwrap().name, kind.as_str());

        assert_eq!(reopened.delete_node(&inserted).unwrap(), kind);
        assert_eq!(reopened.xml(), STRUCTURE_SOURCE);
        assert!(reopened.validation().is_valid());
        assert!(reopened.is_dirty());
        Schema::parse(reopened.xml()).unwrap();
    }

    #[test]
    fn inserts_and_removes_cube_with_save_and_reparse() {
        assert_structure_roundtrip(StructureNodeKind::Cube, Vec::new());
    }

    #[test]
    fn inserts_and_removes_dimension_with_save_and_reparse() {
        assert_structure_roundtrip(StructureNodeKind::Dimension, Vec::new());
    }

    #[test]
    fn inserts_and_removes_hierarchy_with_save_and_reparse() {
        let model = WorkbenchModel::from_xml(STRUCTURE_SOURCE);
        let parent = child_path(&model, &[], "Dimension", "Existing Dimension");
        assert_structure_roundtrip(StructureNodeKind::Hierarchy, parent);
    }

    #[test]
    fn inserts_and_removes_level_with_save_and_reparse() {
        let model = WorkbenchModel::from_xml(STRUCTURE_SOURCE);
        let dimension = child_path(&model, &[], "Dimension", "Existing Dimension");
        let parent = child_path(&model, &dimension, "Hierarchy", "Existing Hierarchy");
        assert_structure_roundtrip(StructureNodeKind::Level, parent);
    }

    #[test]
    fn inserts_and_removes_measure_with_save_and_reparse() {
        let model = WorkbenchModel::from_xml(STRUCTURE_SOURCE);
        let parent = child_path(&model, &[], "Cube", "Existing Cube");
        assert_structure_roundtrip(StructureNodeKind::Measure, parent);
    }

    #[test]
    fn structure_operations_reject_invalid_parent_and_root_deletion() {
        let mut model = WorkbenchModel::from_xml(STRUCTURE_SOURCE);
        let original = model.xml().to_owned();
        assert!(matches!(
            model.add_level(&[]),
            Err(WorkbenchError::InvalidStructureParent { .. })
        ));
        assert_eq!(model.xml(), original);
        assert!(!model.is_dirty());
        assert!(matches!(
            model.delete_node(&[]),
            Err(WorkbenchError::CannotDeleteRoot)
        ));
        assert_eq!(model.xml(), original);
    }

    #[test]
    fn edits_nested_cube_and_roundtrips_the_modified_document() {
        let mut model = WorkbenchModel::from_file(foodmart_path()).unwrap();
        assert!(model.validation().is_valid());
        let sales = cube_path(&model, "Sales");
        model
            .set_attribute(&sales, "caption", "Sales & Profit <Rust>")
            .unwrap();
        model.set_attribute(&sales, "name", "Sales Rust").unwrap();
        assert!(model.is_dirty());

        let output = TempPath::new("foodmart-roundtrip");
        model.save_as(&output.0).unwrap();
        assert!(!model.is_dirty());

        let reopened = WorkbenchModel::from_file(&output.0).unwrap();
        assert!(reopened.validation().is_valid());
        let edited_cube = reopened
            .element(&cube_path(&reopened, "Sales Rust"))
            .unwrap();
        assert_eq!(edited_cube.attr("caption"), Some("Sales & Profit <Rust>"));
        Schema::parse(reopened.xml()).unwrap();
    }

    #[test]
    fn reports_invalid_xml_and_refuses_to_save_it() {
        let mut model = WorkbenchModel::from_xml("<Schema name=\"Broken\"><Cube>");
        assert!(matches!(
            model.validation(),
            ValidationStatus::InvalidXml(_)
        ));
        assert!(model.document().is_none());
        assert!(!model.is_dirty());

        let output = TempPath::new("invalid-xml");
        let error = model.save_as(&output.0).unwrap_err();
        assert!(matches!(error, WorkbenchError::InvalidXml(_)));
        assert!(!output.0.exists());

        model.set_xml(VALID_SCHEMA);
        assert!(model.validation().is_valid());
        assert!(model.document().is_some());
        assert!(model.is_dirty());
    }

    #[test]
    fn reports_schema_validation_errors_separately_from_xml_errors() {
        let mut model = WorkbenchModel::from_xml("<Schema name=\"Empty\"/>");
        let ValidationStatus::InvalidSchema(error) = model.validation() else {
            panic!("expected schema validation error");
        };
        assert!(error.contains("no cubes"));
        assert_eq!(model.document().unwrap().root.name, "Schema");

        let output = TempPath::new("invalid-schema");
        let error = model.save_as(&output.0).unwrap_err();
        assert!(matches!(error, WorkbenchError::InvalidSchema(_)));
        assert!(!output.0.exists());
    }

    #[test]
    fn attribute_edit_preserves_all_unrelated_source_formatting() {
        let source = "<?xml version=\"1.0\"?>\n<Schema name=\"Test\">\n  <!-- before cube -->\n  <Cube name='Cube' caption = 'Old'>\n    <Table name='fact' />\n    <!-- before measure -->\n    <Measure name='Measure' column='value' aggregator='sum' />\n  </Cube>\n</Schema>\n";
        let mut model = WorkbenchModel::from_xml(source);
        let cube = cube_path(&model, "Cube");

        model
            .set_attribute(&cube, "caption", "New & 'Rust'")
            .unwrap();

        let expected = source.replacen("'Old'", "'New &amp; &apos;Rust&apos;'", 1);
        assert_eq!(model.xml(), expected);
        assert!(model.xml().contains("  <!-- before cube -->\n"));
        assert!(model.xml().contains("    <Table name='fact' />\n"));
        assert_eq!(
            model.element(&cube).unwrap().attr("caption"),
            Some("New & 'Rust'")
        );
        assert!(model.validation().is_valid());
    }

    #[test]
    fn dirty_state_tracks_edits_reverts_and_saves() {
        let mut model = WorkbenchModel::from_xml(VALID_SCHEMA);
        let original = model.xml().to_owned();
        assert!(!model.is_dirty());

        assert!(model.set_attribute(&[], "description", "Changed").unwrap());
        assert!(model.is_dirty());
        assert!(!model.set_attribute(&[], "description", "Changed").unwrap());

        model.set_xml(original);
        assert!(!model.is_dirty());
        assert_eq!(model.element(&[]).unwrap().attr("description"), None);

        model.set_attribute(&[], "description", "Saved").unwrap();
        let output = TempPath::new("dirty-transitions");
        model.save_as(&output.0).unwrap();
        assert!(!model.is_dirty());
        assert_eq!(model.path(), Some(output.0.as_path()));

        model.remove_attribute(&[], "description").unwrap();
        assert!(model.is_dirty());
        model.set_xml(std::fs::read_to_string(&output.0).unwrap());
        assert!(!model.is_dirty());
    }
}
