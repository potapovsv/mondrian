use quick_xml::NsReader;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;
use std::collections::BTreeMap;

#[derive(Debug, PartialEq)]
pub(crate) struct CanonicalElement {
    namespace: String,
    name: String,
    attributes: BTreeMap<String, String>,
    text: String,
    children: Vec<CanonicalElement>,
}

pub(crate) fn assert_canonical_eq(actual: &str, expected: &str) {
    let actual = canonicalize(actual).unwrap();
    let expected = canonicalize(expected).unwrap();
    assert_eq!(actual, expected);
}

pub(crate) fn element_fragment<'a>(xml: &'a str, name: &str) -> &'a str {
    let mut offset = 0;
    loop {
        let relative = xml[offset..]
            .find(&format!("<{name}"))
            .unwrap_or_else(|| panic!("missing element {name} in {xml}"));
        let start = offset + relative;
        let after_name = start + name.len() + 1;
        if matches!(
            xml.as_bytes()[after_name],
            b'>' | b' ' | b'\t' | b'\r' | b'\n'
        ) {
            let close = format!("</{name}>");
            let end = xml[start..]
                .find(&close)
                .map(|end| start + end + close.len())
                .unwrap_or_else(|| panic!("missing closing element {name}"));
            return &xml[start..end];
        }
        offset = after_name;
    }
}

fn canonicalize(xml: &str) -> Result<CanonicalElement, String> {
    let mut reader = NsReader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut stack = Vec::new();
    let mut root = None;
    loop {
        let (namespace, event) = reader
            .read_resolved_event()
            .map_err(|error| error.to_string())?;
        match event {
            Event::Start(start) => stack.push(read_element(&start, namespace)?),
            Event::Empty(start) => {
                let element = read_element(&start, namespace)?;
                attach(element, &mut stack, &mut root)?;
            }
            Event::End(_) => {
                let element = stack.pop().ok_or("unexpected closing element")?;
                attach(element, &mut stack, &mut root)?;
            }
            Event::Text(text) => {
                let text = text.xml_content().map_err(|error| error.to_string())?;
                if let Some(element) = stack.last_mut() {
                    if !text.trim().is_empty() {
                        element.text.push_str(text.trim());
                    }
                }
            }
            Event::CData(text) => {
                let text = text.decode().map_err(|error| error.to_string())?;
                if let Some(element) = stack.last_mut() {
                    element.text.push_str(text.trim());
                }
            }
            Event::GeneralRef(reference) => {
                let value = match reference.as_ref() {
                    b"lt" => "<",
                    b"gt" => ">",
                    b"amp" => "&",
                    b"apos" => "'",
                    b"quot" => "\"",
                    _ => return Err("unsupported entity".into()),
                };
                if let Some(element) = stack.last_mut() {
                    element.text.push_str(value);
                }
            }
            Event::DocType(_) => return Err("DTD is not accepted".into()),
            Event::Eof => break,
            Event::Decl(_) | Event::PI(_) | Event::Comment(_) => {}
        }
    }
    root.ok_or_else(|| "missing document element".into())
}

fn read_element(
    start: &BytesStart<'_>,
    namespace: ResolveResult<'_>,
) -> Result<CanonicalElement, String> {
    let namespace = match namespace {
        ResolveResult::Bound(namespace) => std::str::from_utf8(namespace.0)
            .map_err(|error| error.to_string())?
            .to_owned(),
        ResolveResult::Unbound => String::new(),
        ResolveResult::Unknown(prefix) => {
            return Err(format!(
                "unknown namespace prefix {}",
                String::from_utf8_lossy(&prefix)
            ));
        }
    };
    let name = std::str::from_utf8(start.local_name().as_ref())
        .map_err(|error| error.to_string())?
        .to_owned();
    let mut attributes = BTreeMap::new();
    for attribute in start.attributes().with_checks(true) {
        let attribute = attribute.map_err(|error| error.to_string())?;
        let raw_name =
            std::str::from_utf8(attribute.key.as_ref()).map_err(|error| error.to_string())?;
        if raw_name == "xmlns" || raw_name.starts_with("xmlns:") {
            continue;
        }
        let name = raw_name
            .rsplit_once(':')
            .map(|(_, name)| name)
            .unwrap_or(raw_name)
            .to_owned();
        attributes.insert(
            name,
            attribute
                .unescape_value()
                .map_err(|error| error.to_string())?
                .into_owned(),
        );
    }
    Ok(CanonicalElement {
        namespace,
        name,
        attributes,
        text: String::new(),
        children: Vec::new(),
    })
}

fn attach(
    element: CanonicalElement,
    stack: &mut [CanonicalElement],
    root: &mut Option<CanonicalElement>,
) -> Result<(), String> {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(element);
    } else if root.replace(element).is_some() {
        return Err("multiple document elements".into());
    }
    Ok(())
}
