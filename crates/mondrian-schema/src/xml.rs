use mondrian::{Error, Result};
use quick_xml::Reader;
use quick_xml::events::Event;
use std::fmt::Write as _;

#[derive(Clone, Debug, PartialEq)]
pub struct XmlDocument {
    pub declaration: Option<String>,
    pub root: XmlElement,
}

#[derive(Clone, Debug, PartialEq)]
pub struct XmlElement {
    pub name: String,
    pub attributes: Vec<(String, String)>,
    pub children: Vec<XmlNode>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum XmlNode {
    Element(XmlElement),
    Text(String),
    CData(String),
    Comment(String),
}

impl XmlDocument {
    pub fn parse(input: &str) -> Result<Self> {
        let mut reader = Reader::from_str(input);
        reader.config_mut().trim_text(false);
        let mut stack: Vec<XmlElement> = Vec::new();
        let mut root = None;
        let mut declaration = None;

        loop {
            match reader.read_event() {
                Ok(Event::Start(event)) => {
                    stack.push(read_element(&event, true)?);
                }
                Ok(Event::Empty(event)) => {
                    let element = read_element(&event, false)?;
                    append_element(element, &mut stack, &mut root)?;
                }
                Ok(Event::End(_)) => {
                    let element = stack
                        .pop()
                        .ok_or_else(|| Error::Xml("unexpected closing XML element".into()))?;
                    append_element(element, &mut stack, &mut root)?;
                }
                Ok(Event::Text(event)) => {
                    let text = event
                        .decode()
                        .map_err(|error| Error::Xml(error.to_string()))?
                        .into_owned();
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(XmlNode::Text(text));
                    } else if !text.trim().is_empty() {
                        return Err(Error::Xml("text outside the root element".into()));
                    }
                }
                Ok(Event::CData(event)) => {
                    let text = event
                        .decode()
                        .map_err(|error| Error::Xml(error.to_string()))?
                        .into_owned();
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(XmlNode::CData(text));
                    }
                }
                Ok(Event::Comment(event)) => {
                    let text = event
                        .decode()
                        .map_err(|error| Error::Xml(error.to_string()))?
                        .into_owned();
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(XmlNode::Comment(text));
                    }
                }
                Ok(Event::Decl(event)) => {
                    declaration = Some(
                        String::from_utf8(event.as_ref().to_vec())
                            .map_err(|error| Error::Xml(error.to_string()))?,
                    );
                }
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(error) => {
                    return Err(Error::Xml(format!(
                        "{} at byte {}",
                        error,
                        reader.error_position()
                    )));
                }
            }
        }
        if !stack.is_empty() {
            return Err(Error::Xml("unclosed XML element".into()));
        }
        Ok(Self {
            declaration,
            root: root.ok_or_else(|| Error::Xml("missing root XML element".into()))?,
        })
    }

    pub fn to_xml(&self) -> String {
        let mut output = String::new();
        if let Some(declaration) = &self.declaration {
            let _ = write!(output, "<?{declaration}?>");
        }
        self.root.write_xml(&mut output);
        output
    }
}

fn read_element(event: &quick_xml::events::BytesStart<'_>, _open: bool) -> Result<XmlElement> {
    let name = String::from_utf8(event.name().as_ref().to_vec())
        .map_err(|error| Error::Xml(error.to_string()))?;
    let mut attributes = Vec::new();
    for attribute in event.attributes().with_checks(false) {
        let attribute = attribute.map_err(|error| Error::Xml(error.to_string()))?;
        let key = String::from_utf8(attribute.key.as_ref().to_vec())
            .map_err(|error| Error::Xml(error.to_string()))?;
        let value = attribute
            .unescape_value()
            .map_err(|error| Error::Xml(error.to_string()))?
            .into_owned();
        attributes.push((key, value));
    }
    Ok(XmlElement {
        name,
        attributes,
        children: Vec::new(),
    })
}

fn append_element(
    element: XmlElement,
    stack: &mut [XmlElement],
    root: &mut Option<XmlElement>,
) -> Result<()> {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(XmlNode::Element(element));
    } else if root.replace(element).is_some() {
        return Err(Error::Xml("multiple root XML elements".into()));
    }
    Ok(())
}

impl XmlElement {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn child(&self, name: &str) -> Option<&XmlElement> {
        self.children().find(|child| child.name == name)
    }

    pub fn children(&self) -> impl Iterator<Item = &XmlElement> {
        self.children.iter().filter_map(|node| match node {
            XmlNode::Element(element) => Some(element),
            _ => None,
        })
    }

    pub fn children_named(&self, name: &str) -> impl Iterator<Item = &XmlElement> {
        self.children().filter(move |child| child.name == name)
    }

    pub fn text(&self) -> String {
        self.children
            .iter()
            .filter_map(|node| match node {
                XmlNode::Text(text) | XmlNode::CData(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    pub fn descendants(&self, name: &str) -> Vec<&XmlElement> {
        let mut result = Vec::new();
        for child in self.children() {
            if child.name == name {
                result.push(child);
            }
            result.extend(child.descendants(name));
        }
        result
    }

    fn write_xml(&self, output: &mut String) {
        let _ = write!(output, "<{}", self.name);
        for (name, value) in &self.attributes {
            let _ = write!(output, " {name}=\"{}\"", escape(value, true));
        }
        if self.children.is_empty() {
            output.push_str("/>");
            return;
        }
        output.push('>');
        for child in &self.children {
            match child {
                XmlNode::Element(element) => element.write_xml(output),
                XmlNode::Text(text) => output.push_str(&escape(text, false)),
                XmlNode::CData(text) => {
                    let _ = write!(output, "<![CDATA[{text}]]>");
                }
                XmlNode::Comment(text) => {
                    let _ = write!(output, "<!--{text}-->");
                }
            }
        }
        let _ = write!(output, "</{}>", self.name);
    }
}

fn escape(value: &str, attribute: bool) -> String {
    let mut result = value.replace('&', "&amp;").replace('<', "&lt;");
    if attribute {
        result = result.replace('"', "&quot;");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_elements_comments_cdata_and_attributes() {
        let source = "<?xml version=\"1.0\"?><Schema name=\"A &amp; B\"><!--x--><Formula><![CDATA[a < b]]></Formula><Empty/></Schema>";
        let document = XmlDocument::parse(source).unwrap();
        assert_eq!(document.root.attr("name"), Some("A & B"));
        let output = document.to_xml();
        let reparsed = XmlDocument::parse(&output).unwrap();
        assert_eq!(document, reparsed);
    }
}
