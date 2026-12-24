use crate::constants::*;
use crate::{
    AlterCommand, DiscoverRequest, ExecuteCommand, ExecuteRequest, PropertyList, RequestContext,
    SessionAction, SessionHeader, XmlaError, XmlaRequest,
};
use quick_xml::NsReader;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;
use std::collections::BTreeMap;

const MAX_XML_DEPTH: usize = 128;
const MAX_XML_ELEMENTS: usize = 100_000;

#[derive(Debug)]
struct Attribute {
    name: String,
    value: String,
}

#[derive(Debug)]
struct Element {
    namespace: Option<String>,
    local_name: String,
    attributes: Vec<Attribute>,
    children: Vec<Element>,
    text: String,
}

impl Element {
    fn is(&self, namespace: &str, local_name: &str) -> bool {
        self.namespace.as_deref() == Some(namespace) && self.local_name == local_name
    }

    fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|attribute| attribute.name == name)
            .map(|attribute| attribute.value.as_str())
    }

    fn attribute_by_local_name(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|attribute| {
                attribute.name == name
                    || attribute
                        .name
                        .rsplit_once(':')
                        .is_some_and(|(_, local_name)| local_name == name)
            })
            .map(|attribute| attribute.value.as_str())
    }

    fn children_in<'a>(
        &'a self,
        namespace: &'static str,
        local_name: &'static str,
    ) -> impl Iterator<Item = &'a Element> {
        self.children
            .iter()
            .filter(move |child| child.is(namespace, local_name))
    }

    fn text_content(&self) -> String {
        let mut text = self.text.clone();
        for child in &self.children {
            text.push_str(&child.text_content());
        }
        text
    }
}

pub fn parse(soap_body: &str) -> Result<XmlaRequest, XmlaError> {
    let envelope = parse_document(soap_body)?;
    if !envelope.is(NS_SOAP_ENV, "Envelope") {
        return Err(XmlaError::InvalidEnvelope(
            "root element must be SOAP 1.1 Envelope".into(),
        ));
    }

    let headers: Vec<_> = envelope.children_in(NS_SOAP_ENV, "Header").collect();
    if headers.len() > 1 {
        return Err(XmlaError::InvalidEnvelope(
            "Envelope must contain at most one Header".into(),
        ));
    }
    let bodies: Vec<_> = envelope.children_in(NS_SOAP_ENV, "Body").collect();
    if bodies.len() != 1 {
        return Err(XmlaError::InvalidEnvelope(
            "Envelope must contain exactly one Body".into(),
        ));
    }

    let context = match headers.first() {
        Some(header) => parse_header(header)?,
        None => RequestContext::default(),
    };
    parse_body(bodies[0], context)
}

fn parse_document(input: &str) -> Result<Element, XmlaError> {
    let mut reader = NsReader::from_str(input);
    reader.config_mut().trim_text(false);
    reader.config_mut().check_end_names = true;

    let mut stack: Vec<Element> = Vec::new();
    let mut root = None;
    let mut element_count = 0usize;

    loop {
        let (resolved_namespace, event) = reader
            .read_resolved_event()
            .map_err(|error| XmlaError::MalformedXml(error.to_string()))?;
        match event {
            Event::Start(start) => {
                if stack.len() >= MAX_XML_DEPTH {
                    return Err(XmlaError::MalformedXml(format!(
                        "XML nesting exceeds {MAX_XML_DEPTH} elements"
                    )));
                }
                element_count += 1;
                if element_count > MAX_XML_ELEMENTS {
                    return Err(XmlaError::MalformedXml(format!(
                        "XML contains more than {MAX_XML_ELEMENTS} elements"
                    )));
                }
                stack.push(read_element(&start, resolved_namespace)?);
            }
            Event::Empty(start) => {
                if stack.len() >= MAX_XML_DEPTH {
                    return Err(XmlaError::MalformedXml(format!(
                        "XML nesting exceeds {MAX_XML_DEPTH} elements"
                    )));
                }
                element_count += 1;
                if element_count > MAX_XML_ELEMENTS {
                    return Err(XmlaError::MalformedXml(format!(
                        "XML contains more than {MAX_XML_ELEMENTS} elements"
                    )));
                }
                let element = read_element(&start, resolved_namespace)?;
                attach_element(element, &mut stack, &mut root)?;
            }
            Event::End(_) => {
                let element = stack
                    .pop()
                    .ok_or_else(|| XmlaError::MalformedXml("unexpected closing element".into()))?;
                attach_element(element, &mut stack, &mut root)?;
            }
            Event::Text(text) => {
                let text = text
                    .xml_content()
                    .map_err(|error| XmlaError::MalformedXml(error.to_string()))?;
                if let Some(element) = stack.last_mut() {
                    element.text.push_str(&text);
                } else if !text.trim().is_empty() {
                    return Err(XmlaError::MalformedXml(
                        "text is not allowed outside the document element".into(),
                    ));
                }
            }
            Event::CData(text) => {
                let text = text
                    .decode()
                    .map_err(|error| XmlaError::MalformedXml(error.to_string()))?;
                let element = stack.last_mut().ok_or_else(|| {
                    XmlaError::MalformedXml("CDATA is outside the document element".into())
                })?;
                element.text.push_str(&text);
            }
            Event::GeneralRef(reference) => {
                let value = resolve_entity(reference.as_ref())?;
                let element = stack.last_mut().ok_or_else(|| {
                    XmlaError::MalformedXml(
                        "entity reference is outside the document element".into(),
                    )
                })?;
                element.text.push_str(value);
            }
            Event::DocType(_) => return Err(XmlaError::DtdForbidden),
            Event::Eof => break,
            Event::Decl(_) | Event::PI(_) | Event::Comment(_) => {}
        }
    }

    if !stack.is_empty() {
        return Err(XmlaError::MalformedXml("unclosed XML element".into()));
    }
    root.ok_or_else(|| XmlaError::MalformedXml("document has no root element".into()))
}

fn read_element(
    start: &BytesStart<'_>,
    resolved_namespace: ResolveResult<'_>,
) -> Result<Element, XmlaError> {
    let namespace = match resolved_namespace {
        ResolveResult::Bound(namespace) if !namespace.0.is_empty() => Some(
            std::str::from_utf8(namespace.0)
                .map_err(|error| XmlaError::MalformedXml(error.to_string()))?
                .to_owned(),
        ),
        ResolveResult::Bound(_) | ResolveResult::Unbound => None,
        ResolveResult::Unknown(prefix) => {
            return Err(XmlaError::MalformedXml(format!(
                "unbound namespace prefix {:?}",
                String::from_utf8_lossy(&prefix)
            )));
        }
    };
    let local_name = std::str::from_utf8(start.local_name().as_ref())
        .map_err(|error| XmlaError::MalformedXml(error.to_string()))?
        .to_owned();
    let mut attributes = Vec::new();
    for attribute in start.attributes().with_checks(true) {
        let attribute = attribute.map_err(|error| XmlaError::MalformedXml(error.to_string()))?;
        let name = std::str::from_utf8(attribute.key.as_ref())
            .map_err(|error| XmlaError::MalformedXml(error.to_string()))?
            .to_owned();
        if name == "xmlns" || name.starts_with("xmlns:") {
            continue;
        }
        let value = attribute
            .unescape_value()
            .map_err(|error| XmlaError::MalformedXml(error.to_string()))?
            .into_owned();
        attributes.push(Attribute { name, value });
    }
    Ok(Element {
        namespace,
        local_name,
        attributes,
        children: Vec::new(),
        text: String::new(),
    })
}

fn attach_element(
    element: Element,
    stack: &mut [Element],
    root: &mut Option<Element>,
) -> Result<(), XmlaError> {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(element);
    } else if root.is_some() {
        return Err(XmlaError::MalformedXml(
            "document contains multiple root elements".into(),
        ));
    } else {
        *root = Some(element);
    }
    Ok(())
}

fn resolve_entity(reference: &[u8]) -> Result<&'static str, XmlaError> {
    match reference {
        b"lt" => Ok("<"),
        b"gt" => Ok(">"),
        b"amp" => Ok("&"),
        b"apos" => Ok("'"),
        b"quot" => Ok("\""),
        _ => Err(XmlaError::MalformedXml(
            "only predefined XML entity references are allowed".into(),
        )),
    }
}

fn parse_header(header: &Element) -> Result<RequestContext, XmlaError> {
    let mut context = RequestContext::default();
    for element in &header.children {
        if element.is(NS_WS_SECURITY, "Security") {
            if context.username.is_some() {
                return Err(XmlaError::InvalidHeader(
                    "multiple Security headers are not allowed".into(),
                ));
            }
            parse_security(element, &mut context)?;
            continue;
        }

        let must_understand = match element.attribute_by_local_name("mustUnderstand") {
            Some("1") | Some("true") => true,
            Some("0") | Some("false") => false,
            Some(value) => {
                return Err(XmlaError::InvalidHeader(format!(
                    "invalid mustUnderstand value {value:?}"
                )));
            }
            None => false,
        };
        let has_must_understand = element.attribute_by_local_name("mustUnderstand").is_some();
        if has_must_understand && !must_understand {
            continue;
        }

        let action = if element.is(NS_XMLA, "BeginSession") {
            Some(SessionAction::Begin)
        } else if element.is(NS_XMLA, "Session") {
            Some(SessionAction::Continue)
        } else if element.is(NS_XMLA, "EndSession") {
            Some(SessionAction::End)
        } else {
            None
        };

        if let Some(action) = action {
            if context.session.is_some() {
                return Err(XmlaError::InvalidHeader(
                    "multiple session headers are not allowed".into(),
                ));
            }
            let id = match action {
                SessionAction::Begin => None,
                SessionAction::Continue | SessionAction::End => {
                    let id = element.attribute("SessionId").ok_or_else(|| {
                        XmlaError::InvalidHeader(format!(
                            "{} requires a SessionId attribute",
                            element.local_name
                        ))
                    })?;
                    if id.is_empty() {
                        return Err(XmlaError::InvalidHeader(
                            "SessionId must not be empty".into(),
                        ));
                    }
                    Some(id.to_owned())
                }
            };
            context.session = Some(SessionHeader { action, id });
        } else if must_understand {
            return Err(XmlaError::UnknownMustUnderstandHeader(format!(
                "{} in namespace {}",
                element.local_name,
                element.namespace.as_deref().unwrap_or_default()
            )));
        }
    }
    Ok(context)
}

fn parse_security(security: &Element, context: &mut RequestContext) -> Result<(), XmlaError> {
    let tokens: Vec<_> = security
        .children_in(NS_WS_SECURITY, "UsernameToken")
        .collect();
    if tokens.len() != 1 {
        return Err(XmlaError::InvalidHeader(
            "Security must contain exactly one UsernameToken".into(),
        ));
    }
    let usernames: Vec<_> = tokens[0].children_in(NS_WS_SECURITY, "Username").collect();
    if usernames.len() != 1 {
        return Err(XmlaError::InvalidHeader(
            "UsernameToken must contain exactly one Username".into(),
        ));
    }
    let passwords: Vec<_> = tokens[0].children_in(NS_WS_SECURITY, "Password").collect();
    if passwords.len() > 1 {
        return Err(XmlaError::InvalidHeader(
            "UsernameToken must contain at most one Password".into(),
        ));
    }
    context.username = Some(usernames[0].text_content());
    context.password = passwords.first().map(|password| password.text_content());
    Ok(())
}

fn parse_body(body: &Element, context: RequestContext) -> Result<XmlaRequest, XmlaError> {
    if body.children.len() != 1 {
        return Err(XmlaError::InvalidBody(format!(
            "Body must contain exactly one XML/A method, found {} elements",
            body.children.len()
        )));
    }
    let method = &body.children[0];
    if method.is(NS_XMLA, "Discover") {
        parse_discover(method, context).map(XmlaRequest::Discover)
    } else if method.is(NS_XMLA, "Execute") {
        parse_execute(method, context).map(XmlaRequest::Execute)
    } else {
        Err(XmlaError::InvalidBody(format!(
            "unknown method {} in namespace {}",
            method.local_name,
            method.namespace.as_deref().unwrap_or_default()
        )))
    }
}

fn parse_discover(
    discover: &Element,
    context: RequestContext,
) -> Result<DiscoverRequest, XmlaError> {
    let request_types: Vec<_> = discover.children_in(NS_XMLA, "RequestType").collect();
    if request_types.len() != 1 {
        return Err(XmlaError::InvalidRequestType(format!(
            "expected one RequestType, found {}",
            request_types.len()
        )));
    }
    let request_type = request_types[0].text_content().trim().to_owned();
    if request_type.is_empty() {
        return Err(XmlaError::InvalidRequestType(
            "RequestType must not be empty".into(),
        ));
    }

    let restrictions: Vec<_> = discover.children_in(NS_XMLA, "Restrictions").collect();
    if restrictions.len() != 1 {
        return Err(XmlaError::InvalidRestrictions(format!(
            "expected one Restrictions, found {}",
            restrictions.len()
        )));
    }
    let properties: Vec<_> = discover.children_in(NS_XMLA, "Properties").collect();
    if properties.len() != 1 {
        return Err(XmlaError::InvalidProperties(format!(
            "expected one Properties, found {}",
            properties.len()
        )));
    }

    Ok(DiscoverRequest {
        request_type,
        restrictions: parse_restrictions(restrictions[0])?,
        properties: parse_properties(properties[0])?,
        context,
    })
}

fn parse_restrictions(restrictions: &Element) -> Result<BTreeMap<String, Vec<String>>, XmlaError> {
    let lists: Vec<_> = restrictions
        .children_in(NS_XMLA, "RestrictionList")
        .collect();
    if lists.len() > 1 {
        return Err(XmlaError::InvalidRestrictionList(format!(
            "expected at most one RestrictionList, found {}",
            lists.len()
        )));
    }
    let mut result = BTreeMap::<String, Vec<String>>::new();
    if let Some(list) = lists.first() {
        for restriction in list.children.iter().filter(|child| child.is_ns_xmla()) {
            let values = result.entry(restriction.local_name.clone()).or_default();
            let value_elements: Vec<_> = restriction
                .children
                .iter()
                .filter(|child| child.is(NS_XMLA, "Value"))
                .collect();
            if value_elements.is_empty() {
                if !restriction.text.trim().is_empty() {
                    values.push(restriction.text_content());
                }
            } else {
                values.extend(value_elements.iter().map(|value| value.text_content()));
            }
        }
    }
    Ok(result)
}

trait XmlaElement {
    fn is_ns_xmla(&self) -> bool;
}

impl XmlaElement for Element {
    fn is_ns_xmla(&self) -> bool {
        self.namespace.as_deref() == Some(NS_XMLA)
    }
}

fn parse_properties(properties: &Element) -> Result<PropertyList, XmlaError> {
    let lists: Vec<_> = properties.children_in(NS_XMLA, "PropertyList").collect();
    if lists.len() > 1 {
        return Err(XmlaError::InvalidPropertyList(format!(
            "expected at most one PropertyList, found {}",
            lists.len()
        )));
    }
    let mut result = PropertyList::default();
    if let Some(list) = lists.first() {
        for property in list.children.iter().filter(|child| child.is_ns_xmla()) {
            result.insert(property.local_name.clone(), property.text_content());
        }
    }
    Ok(result)
}

fn parse_execute(execute: &Element, context: RequestContext) -> Result<ExecuteRequest, XmlaError> {
    let commands: Vec<_> = execute.children_in(NS_XMLA, "Command").collect();
    if commands.len() != 1 {
        return Err(XmlaError::InvalidCommand(format!(
            "expected one Command, found {}",
            commands.len()
        )));
    }
    let properties: Vec<_> = execute.children_in(NS_XMLA, "Properties").collect();
    if properties.len() != 1 {
        return Err(XmlaError::InvalidProperties(format!(
            "expected one Properties, found {}",
            properties.len()
        )));
    }
    let parameters: Vec<_> = execute.children_in(NS_XMLA, "Parameters").collect();
    if parameters.len() > 1 {
        return Err(XmlaError::InvalidCommand(format!(
            "expected at most one Parameters element, found {}",
            parameters.len()
        )));
    }

    Ok(ExecuteRequest {
        command: parse_command(commands[0])?,
        properties: parse_properties(properties[0])?,
        parameters: parameters
            .first()
            .map(|element| parse_parameters(element))
            .transpose()?
            .unwrap_or_default(),
        context,
    })
}

fn parse_command(command: &Element) -> Result<ExecuteCommand, XmlaError> {
    if command.children.len() != 1 {
        if command.children.len() > 1
            && command
                .children
                .iter()
                .all(|child| child.is(NS_XMLA, "Statement"))
        {
            return Err(XmlaError::InvalidStatement(format!(
                "Command must contain exactly one Statement, found {}",
                command.children.len()
            )));
        }
        return Err(XmlaError::InvalidCommand(format!(
            "Command must contain exactly one child element, found {}",
            command.children.len()
        )));
    }
    let child = &command.children[0];
    if !child.is_ns_xmla() {
        return Err(XmlaError::InvalidCommand(
            "Command child must use the XML/A namespace".into(),
        ));
    }
    match child.local_name.as_str() {
        "Statement" => Ok(ExecuteCommand::Statement(
            child.text_content().replace('\r', ""),
        )),
        "Cancel" => Ok(ExecuteCommand::Cancel),
        "Alter" => {
            let objects: Vec<_> = child.children_in(NS_XMLA, "Object").collect();
            if objects.len() > 1 {
                return Err(XmlaError::InvalidCommand(
                    "Alter must contain at most one Object".into(),
                ));
            }
            let database_id = match objects.first() {
                Some(object) => {
                    let ids: Vec<_> = object.children_in(NS_XMLA, "DatabaseID").collect();
                    if ids.len() > 1 {
                        return Err(XmlaError::InvalidCommand(
                            "Object must contain at most one DatabaseID".into(),
                        ));
                    }
                    ids.first().map(|id| id.text_content().replace('\r', ""))
                }
                None => None,
            };
            let definitions: Vec<_> = child.children_in(NS_XMLA, "ObjectDefinition").collect();
            if definitions.len() > 1 {
                return Err(XmlaError::InvalidCommand(
                    "Alter must contain at most one ObjectDefinition".into(),
                ));
            }
            Ok(ExecuteCommand::Alter(AlterCommand {
                database_id,
                object_definition: definitions.first().map(|value| value.text_content()),
            }))
        }
        name => Err(XmlaError::InvalidCommand(format!(
            "unsupported Command child {name}"
        ))),
    }
}

fn parse_parameters(element: &Element) -> Result<BTreeMap<String, String>, XmlaError> {
    let mut parameters = BTreeMap::new();
    for parameter in element.children_in(NS_XMLA, "Parameter") {
        let names: Vec<_> = parameter.children_in(NS_XMLA, "Name").collect();
        let values: Vec<_> = parameter.children_in(NS_XMLA, "Value").collect();
        if names.len() != 1 || values.len() != 1 {
            return Err(XmlaError::InvalidCommand(
                "each Parameter must contain exactly one Name and Value".into(),
            ));
        }
        parameters.insert(names[0].text_content(), values[0].text_content());
    }
    Ok(parameters)
}
