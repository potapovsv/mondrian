use crate::{ConfigError, properties::escape_java_property};
use quick_xml::Reader;
use quick_xml::events::Event;
use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyType {
    String,
    Integer,
    Double,
    Boolean,
}

impl PropertyType {
    pub fn name(self) -> &'static str {
        match self {
            Self::String => "String",
            Self::Integer => "int",
            Self::Double => "double",
            Self::Boolean => "boolean",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PropertyValue {
    String(String),
    Integer(i32),
    Double(f64),
    Boolean(bool),
}

impl PropertyValue {
    pub fn property_type(&self) -> PropertyType {
        match self {
            Self::String(_) => PropertyType::String,
            Self::Integer(_) => PropertyType::Integer,
            Self::Double(_) => PropertyType::Double,
            Self::Boolean(_) => PropertyType::Boolean,
        }
    }

    pub fn type_name(&self) -> &'static str {
        self.property_type().name()
    }

    pub fn to_java_string(&self) -> String {
        match self {
            Self::String(value) => value.clone(),
            Self::Integer(value) => value.to_string(),
            Self::Double(value) => value.to_string(),
            Self::Boolean(value) => value.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PropertyDefinition {
    pub name: String,
    pub path: String,
    pub property_type: PropertyType,
    pub default: Option<PropertyValue>,
    pub description: String,
    pub category: String,
    pub core: bool,
}

impl PropertyDefinition {
    pub fn parse_value(&self, value: &str) -> Result<PropertyValue, String> {
        parse_typed_value(self.property_type, value)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PropertyDefinitions {
    definitions: Vec<PropertyDefinition>,
    by_path: HashMap<String, usize>,
    by_name: HashMap<String, usize>,
}

impl PropertyDefinitions {
    pub fn parse(input: &str) -> Result<Self, ConfigError> {
        let root = parse_xml(input)?;
        if root.name != "PropertyDefinitions" {
            return Err(ConfigError::Xml(format!(
                "expected PropertyDefinitions root, found {}",
                root.name
            )));
        }
        let mut definitions = Self::default();
        for element in root
            .children
            .iter()
            .filter(|child| child.name == "PropertyDefinition")
        {
            let name = required_text(element, "Name")?;
            let path = required_text(element, "Path")?;
            let type_name = required_text(element, "Type")?;
            let property_type = match type_name.to_ascii_lowercase().as_str() {
                "string" => PropertyType::String,
                "int" | "integer" => PropertyType::Integer,
                "double" => PropertyType::Double,
                "boolean" => PropertyType::Boolean,
                _ => {
                    return Err(ConfigError::Xml(format!(
                        "property `{name}` has unknown type `{type_name}`"
                    )));
                }
            };
            let description = element
                .child("Description")
                .map(description_text)
                .unwrap_or_default()
                .trim()
                .to_owned();
            let default = element
                .child("Default")
                .map(|element| element.text_content().trim().to_owned())
                .map(|value| {
                    parse_typed_value(property_type, &value).map_err(|message| {
                        ConfigError::Xml(format!("invalid default for `{path}`: {message}"))
                    })
                })
                .transpose()?;
            let category = element
                .child("Category")
                .map(|element| element.text_content().trim().to_owned())
                .filter(|category| !category.is_empty())
                .unwrap_or_else(|| "Miscellaneous".to_owned());
            let core = element
                .child("Core")
                .map(|element| element.text_content().trim().eq_ignore_ascii_case("true"))
                .unwrap_or(true);
            definitions.push(PropertyDefinition {
                name,
                path,
                property_type,
                default,
                description,
                category,
                core,
            })?;
        }
        Ok(definitions)
    }

    pub fn builtin() -> Result<Self, ConfigError> {
        Self::parse(include_str!(
            "../../../mondrian/src/main/java/mondrian/olap/MondrianProperties.xml"
        ))
    }

    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        let path = path.as_ref();
        let input = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse(&input)
    }

    pub fn len(&self) -> usize {
        self.definitions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.definitions.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &PropertyDefinition> {
        self.definitions.iter()
    }

    pub fn by_path(&self, path: &str) -> Option<&PropertyDefinition> {
        self.by_path
            .get(path)
            .map(|index| &self.definitions[*index])
    }

    pub fn by_name(&self, name: &str) -> Option<&PropertyDefinition> {
        self.by_name
            .get(&name.to_lowercase())
            .map(|index| &self.definitions[*index])
    }

    pub fn generate_template(&self) -> String {
        let mut definitions = self.definitions.iter().collect::<Vec<_>>();
        definitions.sort_by(|left, right| left.name.cmp(&right.name));
        let mut output = String::from("# Generated from Mondrian property definitions.\n\n");
        for definition in definitions {
            output.push_str(
                "###############################################################################\n",
            );
            for line in definition.description.lines() {
                output.push_str("# ");
                output.push_str(line.trim_end());
                output.push('\n');
            }
            output.push_str("#\n#");
            output.push_str(&definition.path);
            output.push('=');
            if let Some(default) = &definition.default {
                output.push_str(&default.to_java_string());
            }
            output.push_str("\n\n");
        }
        output
    }

    fn push(&mut self, definition: PropertyDefinition) -> Result<(), ConfigError> {
        if self.by_path.contains_key(&definition.path) {
            return Err(ConfigError::Xml(format!(
                "duplicate property path `{}`",
                definition.path
            )));
        }
        let name_key = definition.name.to_lowercase();
        if self.by_name.contains_key(&name_key) {
            return Err(ConfigError::Xml(format!(
                "duplicate property name `{}`",
                definition.name
            )));
        }
        let index = self.definitions.len();
        self.by_path.insert(definition.path.clone(), index);
        self.by_name.insert(name_key, index);
        self.definitions.push(definition);
        Ok(())
    }
}

fn parse_typed_value(property_type: PropertyType, value: &str) -> Result<PropertyValue, String> {
    match property_type {
        PropertyType::String => Ok(PropertyValue::String(value.to_owned())),
        PropertyType::Integer => value
            .parse::<i32>()
            .map(PropertyValue::Integer)
            .map_err(|_| "expected a 32-bit integer".to_owned()),
        PropertyType::Double => value
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .map(PropertyValue::Double)
            .ok_or_else(|| "expected a finite double".to_owned()),
        PropertyType::Boolean if value.eq_ignore_ascii_case("true") => {
            Ok(PropertyValue::Boolean(true))
        }
        PropertyType::Boolean if value.eq_ignore_ascii_case("false") => {
            Ok(PropertyValue::Boolean(false))
        }
        PropertyType::Boolean => Err("expected true or false".to_owned()),
    }
}

fn required_text(element: &Element, name: &str) -> Result<String, ConfigError> {
    element
        .child(name)
        .map(|child| child.text_content().trim().to_owned())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ConfigError::Xml(format!("{} is missing {name}", element.name)))
}

fn description_text(element: &Element) -> String {
    let mut output = String::new();
    element.description_text(&mut output);
    output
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

    fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|child| child.name == name)
    }

    fn text_content(&self) -> String {
        let mut output = self.text.clone();
        for child in &self.children {
            output.push_str(&child.text_content());
        }
        output
    }

    fn description_text(&self, output: &mut String) {
        output.push_str(&self.text);
        for child in &self.children {
            if matches!(child.name.as_str(), "p" | "br" | "li" | "h3" | "blockquote") {
                output.push('\n');
            }
            child.description_text(output);
            if matches!(child.name.as_str(), "p" | "br" | "li" | "h3" | "blockquote") {
                output.push('\n');
            }
        }
    }
}

fn parse_xml(input: &str) -> Result<Element, ConfigError> {
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(false);
    let mut stack = Vec::new();
    let mut root = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => stack.push(Element::new(
                String::from_utf8_lossy(event.name().as_ref()).into_owned(),
            )),
            Ok(Event::Empty(event)) => {
                let element =
                    Element::new(String::from_utf8_lossy(event.name().as_ref()).into_owned());
                append(element, &mut stack, &mut root)?;
            }
            Ok(Event::End(_)) => {
                let element = stack
                    .pop()
                    .ok_or_else(|| ConfigError::Xml("unexpected closing element".to_owned()))?;
                append(element, &mut stack, &mut root)?;
            }
            Ok(Event::Text(event)) => {
                let text = event
                    .decode()
                    .map_err(|error| ConfigError::Xml(error.to_string()))?;
                if let Some(parent) = stack.last_mut() {
                    parent.text.push_str(&text);
                }
            }
            Ok(Event::CData(event)) => {
                let text = event
                    .decode()
                    .map_err(|error| ConfigError::Xml(error.to_string()))?;
                if let Some(parent) = stack.last_mut() {
                    parent.text.push_str(&text);
                }
            }
            Ok(Event::GeneralRef(event)) => {
                let reference = event
                    .decode()
                    .map_err(|error| ConfigError::Xml(error.to_string()))?;
                let text = quick_xml::escape::unescape(&format!("&{reference};"))
                    .map_err(|error| ConfigError::Xml(error.to_string()))?
                    .into_owned();
                if let Some(parent) = stack.last_mut() {
                    parent.text.push_str(&text);
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(ConfigError::Xml(error.to_string())),
        }
    }
    if !stack.is_empty() {
        return Err(ConfigError::Xml("unclosed XML element".to_owned()));
    }
    root.ok_or_else(|| ConfigError::Xml("missing XML root".to_owned()))
}

fn append(
    element: Element,
    stack: &mut [Element],
    root: &mut Option<Element>,
) -> Result<(), ConfigError> {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(element);
    } else if root.replace(element).is_some() {
        return Err(ConfigError::Xml("multiple XML roots".to_owned()));
    }
    Ok(())
}

pub(crate) fn java_property_line(path: &str, value: &str) -> String {
    format!(
        "{}={}",
        escape_java_property(path, true),
        escape_java_property(value, false)
    )
}
