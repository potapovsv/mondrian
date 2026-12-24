use crate::constants::*;
use crate::{Content, ExecuteResult, Rowset, SessionAction, SessionHeader, XmlaError};
use mondrian::{Axis, Member, NonFinite, QueryResult, ScalarValue};
use quick_xml::Writer;
use quick_xml::events::{BytesDecl, BytesStart, BytesText, Event};
use std::borrow::Cow;
use std::collections::BTreeSet;

const UUID_PATTERN: &str =
    "[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}";

struct XmlWriter {
    writer: Writer<Vec<u8>>,
}

impl XmlWriter {
    fn new() -> Self {
        Self {
            writer: Writer::new(Vec::new()),
        }
    }

    fn write<'a>(&mut self, event: Event<'a>) -> Result<(), XmlaError> {
        self.writer
            .write_event(event)
            .map_err(|error| XmlaError::Serialization(error.to_string()))
    }

    fn declaration(&mut self) -> Result<(), XmlaError> {
        self.write(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))
    }

    fn start(&mut self, name: &str, attributes: &[(&str, &str)]) -> Result<(), XmlaError> {
        let mut element = BytesStart::new(name);
        for (key, value) in attributes {
            let value = sanitize_xml(value);
            element.push_attribute((*key, value.as_ref()));
        }
        self.write(Event::Start(element))
    }

    fn empty(&mut self, name: &str, attributes: &[(&str, &str)]) -> Result<(), XmlaError> {
        let mut element = BytesStart::new(name);
        for (key, value) in attributes {
            let value = sanitize_xml(value);
            element.push_attribute((*key, value.as_ref()));
        }
        self.write(Event::Empty(element))
    }

    fn end(&mut self, name: &str) -> Result<(), XmlaError> {
        self.write(Event::End(quick_xml::events::BytesEnd::new(name)))
    }

    fn text(&mut self, value: &str) -> Result<(), XmlaError> {
        let value = sanitize_xml(value);
        self.write(Event::Text(BytesText::new(&value)))
    }

    fn text_element(&mut self, name: &str, value: &str) -> Result<(), XmlaError> {
        self.start(name, &[])?;
        self.text(value)?;
        self.end(name)
    }

    fn raw(&mut self, value: &str) -> Result<(), XmlaError> {
        self.write(Event::Text(BytesText::from_escaped(value)))
    }

    fn finish(self) -> Result<String, XmlaError> {
        String::from_utf8(self.writer.into_inner())
            .map_err(|error| XmlaError::Serialization(error.to_string()))
    }
}

pub fn serialize_discover_response(rowset: &Rowset, content: Content) -> Result<String, XmlaError> {
    let mut writer = XmlWriter::new();
    writer.start("DiscoverResponse", &[("xmlns", NS_XMLA)])?;
    writer.start("return", &[])?;
    writer.start(
        "root",
        &[
            ("xmlns", NS_XMLA_ROWSET),
            ("xmlns:xsi", NS_XSI),
            ("xmlns:xsd", NS_XSD),
            ("xmlns:EX", NS_XMLA_EXCEPTION),
        ],
    )?;
    if content.includes_schema() {
        write_rowset_schema(&mut writer, rowset)?;
    }
    if content.includes_data() {
        write_rowset_rows(&mut writer, rowset)?;
    }
    writer.end("root")?;
    writer.end("return")?;
    writer.end("DiscoverResponse")?;
    writer.finish()
}

pub fn serialize_execute_response(
    result: &ExecuteResult,
    content: Content,
) -> Result<String, XmlaError> {
    let namespace = match result {
        ExecuteResult::Rowset(_) => NS_XMLA_ROWSET,
        ExecuteResult::Multidimensional(_) | ExecuteResult::Mddataset(_) => NS_XMLA_MDDATASET,
        ExecuteResult::Empty => NS_XMLA_EMPTY,
    };
    let mut writer = XmlWriter::new();
    writer.start("ExecuteResponse", &[("xmlns", NS_XMLA)])?;
    writer.start("return", &[])?;
    writer.start(
        "root",
        &[
            ("xmlns", namespace),
            ("xmlns:xsi", NS_XSI),
            ("xmlns:xsd", NS_XSD),
            ("xmlns:EX", NS_XMLA_EXCEPTION),
        ],
    )?;
    match result {
        ExecuteResult::Rowset(rowset) => {
            if content.includes_schema() {
                write_rowset_schema(&mut writer, rowset)?;
            }
            if content.includes_data() {
                write_rowset_rows(&mut writer, rowset)?;
            }
        }
        ExecuteResult::Multidimensional(result) => {
            if content.includes_schema() {
                write_mddataset_schema(&mut writer)?;
            }
            if content.includes_data() {
                write_mddataset(&mut writer, result, None, &[])?;
            }
        }
        ExecuteResult::Mddataset(dataset) => {
            if content.includes_schema() {
                write_mddataset_schema(&mut writer)?;
            }
            if content.includes_data() {
                write_mddataset(
                    &mut writer,
                    &dataset.result,
                    dataset.cube_name.as_deref(),
                    &dataset.cell_properties,
                )?;
            }
        }
        ExecuteResult::Empty => {}
    }
    writer.end("root")?;
    writer.end("return")?;
    writer.end("ExecuteResponse")?;
    writer.finish()
}

pub fn soap_fault(error: &XmlaError) -> String {
    try_soap_fault(error).unwrap_or_else(|_| {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><SOAP-ENV:Envelope xmlns:SOAP-ENV=\"{NS_SOAP_ENV}\"><SOAP-ENV:Body><SOAP-ENV:Fault><faultcode>SOAP-ENV:Server.{MSM_UNKNOWN_CODE}</faultcode><faultstring>Internal Error</faultstring><faultactor>Mondrian</faultactor></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>"
        )
    })
}

fn try_soap_fault(error: &XmlaError) -> Result<String, XmlaError> {
    let mut body = XmlWriter::new();
    body.start("SOAP-ENV:Fault", &[])?;
    body.text_element("faultcode", &error.qualified_fault_code())?;
    body.text_element(
        "faultstring",
        &format!("{} {}", error.fault_string(), error.detail()),
    )?;
    body.text_element("faultactor", FAULT_ACTOR)?;
    body.start("detail", &[])?;
    body.empty(
        "Error",
        &[
            ("ErrorCode", error.error_code()),
            (
                "Description",
                &format!("{FAULT_STRING_PREFIX}{}", error.detail()),
            ),
            ("Source", FAULT_ACTOR),
            ("Help", ""),
        ],
    )?;
    body.end("detail")?;
    body.end("SOAP-ENV:Fault")?;
    envelope(&body.finish()?, None)
}

pub(crate) fn envelope(body: &str, session: Option<&SessionHeader>) -> Result<String, XmlaError> {
    let mut writer = XmlWriter::new();
    writer.declaration()?;
    writer.start(
        "SOAP-ENV:Envelope",
        &[
            ("xmlns:SOAP-ENV", NS_SOAP_ENV),
            ("SOAP-ENV:encodingStyle", NS_SOAP_ENC),
        ],
    )?;
    writer.start("SOAP-ENV:Header", &[])?;
    if let Some(id) = session.and_then(|session| session.id.as_deref()) {
        writer.empty("Session", &[("SessionId", id), ("xmlns", NS_XMLA)])?;
    }
    writer.end("SOAP-ENV:Header")?;
    writer.start("SOAP-ENV:Body", &[])?;
    writer.raw(body)?;
    writer.end("SOAP-ENV:Body")?;
    writer.end("SOAP-ENV:Envelope")?;
    writer.finish()
}

pub(crate) fn response_session(session: Option<&SessionHeader>) -> Option<&SessionHeader> {
    session.filter(|session| {
        matches!(session.action, SessionAction::Continue | SessionAction::End)
            && session.id.is_some()
    })
}

fn write_rowset_schema(writer: &mut XmlWriter, rowset: &Rowset) -> Result<(), XmlaError> {
    writer.start(
        "xsd:schema",
        &[
            ("xmlns:xsd", NS_XSD),
            ("xmlns", NS_XMLA_ROWSET),
            ("xmlns:xsi", NS_XSI),
            ("xmlns:sql", NS_SQL),
            ("targetNamespace", NS_XMLA_ROWSET),
            ("elementFormDefault", "qualified"),
        ],
    )?;
    writer.start("xsd:element", &[("name", "root")])?;
    writer.start("xsd:complexType", &[])?;
    writer.start("xsd:sequence", &[])?;
    writer.empty(
        "xsd:element",
        &[
            ("name", "row"),
            ("type", "row"),
            ("minOccurs", "0"),
            ("maxOccurs", "unbounded"),
        ],
    )?;
    writer.end("xsd:sequence")?;
    writer.end("xsd:complexType")?;
    writer.end("xsd:element")?;

    writer.start("xsd:simpleType", &[("name", "uuid")])?;
    writer.start("xsd:restriction", &[("base", "xsd:string")])?;
    writer.empty("xsd:pattern", &[("value", UUID_PATTERN)])?;
    writer.end("xsd:restriction")?;
    writer.end("xsd:simpleType")?;

    writer.start("xsd:complexType", &[("name", "row")])?;
    writer.start("xsd:sequence", &[])?;
    for column in &rowset.columns {
        let encoded_name = encode_element_name(&column.name);
        let mut attributes = vec![
            ("sql:field", column.name.as_str()),
            ("name", encoded_name.as_str()),
            ("type", column.data_type.xsd_name()),
        ];
        if column.nullable {
            attributes.push(("minOccurs", "0"));
        }
        if column.repeated {
            attributes.push(("maxOccurs", "unbounded"));
        }
        writer.empty("xsd:element", &attributes)?;
    }
    writer.end("xsd:sequence")?;
    writer.end("xsd:complexType")?;
    writer.end("xsd:schema")
}

fn write_rowset_rows(writer: &mut XmlWriter, rowset: &Rowset) -> Result<(), XmlaError> {
    for row in &rowset.rows {
        writer.start("row", &[])?;
        for column in &rowset.columns {
            let values = row.values.get(&column.name).ok_or_else(|| {
                if column.nullable {
                    XmlaError::InvalidRowset(format!(
                        "nullable column {} has no value",
                        column.name
                    ))
                } else {
                    XmlaError::MissingColumn(column.name.clone())
                }
            });
            let values = match values {
                Ok(values) => values,
                Err(_) if column.nullable => continue,
                Err(error) => return Err(error),
            };
            let values: Vec<_> = values.iter().filter(|value| !value.is_null()).collect();
            if values.is_empty() {
                if column.nullable {
                    continue;
                }
                return Err(XmlaError::MissingColumn(column.name.clone()));
            }
            if values.len() > 1 && !column.repeated {
                return Err(XmlaError::InvalidRowset(format!(
                    "column {} does not allow repeated values",
                    column.name
                )));
            }
            let encoded_name = encode_element_name(&column.name);
            for value in values {
                writer.text_element(&encoded_name, &scalar_text(value))?;
            }
        }
        writer.end("row")?;
    }
    Ok(())
}

fn write_mddataset_schema(writer: &mut XmlWriter) -> Result<(), XmlaError> {
    writer.start(
        "xsd:schema",
        &[
            ("xmlns:xsd", NS_XSD),
            ("targetNamespace", NS_XMLA_MDDATASET),
            ("xmlns", NS_XMLA_MDDATASET),
            ("xmlns:xsi", NS_XSI),
            ("xmlns:sql", NS_SQL),
            ("elementFormDefault", "qualified"),
        ],
    )?;

    writer.start("xsd:complexType", &[("name", "MemberType")])?;
    writer.start("xsd:sequence", &[])?;
    for (name, data_type) in [
        ("UName", "xsd:string"),
        ("Caption", "xsd:string"),
        ("LName", "xsd:string"),
        ("LNum", "xsd:unsignedInt"),
        ("DisplayInfo", "xsd:unsignedInt"),
    ] {
        writer.empty("xsd:element", &[("name", name), ("type", data_type)])?;
    }
    writer.start(
        "xsd:sequence",
        &[("minOccurs", "0"), ("maxOccurs", "unbounded")],
    )?;
    writer.empty(
        "xsd:any",
        &[("processContents", "lax"), ("maxOccurs", "unbounded")],
    )?;
    writer.end("xsd:sequence")?;
    writer.end("xsd:sequence")?;
    writer.empty(
        "xsd:attribute",
        &[("name", "Hierarchy"), ("type", "xsd:string")],
    )?;
    writer.end("xsd:complexType")?;

    writer.start("xsd:complexType", &[("name", "PropType")])?;
    writer.empty("xsd:attribute", &[("name", "name"), ("type", "xsd:string")])?;
    writer.empty("xsd:attribute", &[("name", "type"), ("type", "xsd:string")])?;
    writer.end("xsd:complexType")?;

    writer.start("xsd:complexType", &[("name", "TupleType")])?;
    writer.start("xsd:sequence", &[("maxOccurs", "unbounded")])?;
    writer.empty("xsd:element", &[("name", "Member"), ("type", "MemberType")])?;
    writer.end("xsd:sequence")?;
    writer.end("xsd:complexType")?;

    writer.start("xsd:complexType", &[("name", "TuplesType")])?;
    writer.start("xsd:sequence", &[("maxOccurs", "unbounded")])?;
    writer.empty("xsd:element", &[("name", "Tuple"), ("type", "TupleType")])?;
    writer.end("xsd:sequence")?;
    writer.end("xsd:complexType")?;

    writer.start("xsd:complexType", &[("name", "OlapInfo")])?;
    writer.start("xsd:sequence", &[])?;
    writer.start("xsd:element", &[("name", "CubeInfo"), ("minOccurs", "0")])?;
    writer.start("xsd:complexType", &[])?;
    writer.start("xsd:sequence", &[])?;
    writer.start(
        "xsd:element",
        &[("name", "Cube"), ("maxOccurs", "unbounded")],
    )?;
    writer.start("xsd:complexType", &[])?;
    writer.start("xsd:sequence", &[])?;
    writer.empty(
        "xsd:element",
        &[("name", "CubeName"), ("type", "xsd:string")],
    )?;
    writer.end("xsd:sequence")?;
    writer.end("xsd:complexType")?;
    writer.end("xsd:element")?;
    writer.end("xsd:sequence")?;
    writer.end("xsd:complexType")?;
    writer.end("xsd:element")?;
    writer.start("xsd:element", &[("name", "AxesInfo")])?;
    writer.start("xsd:complexType", &[])?;
    writer.start("xsd:sequence", &[])?;
    writer.start(
        "xsd:element",
        &[("name", "AxisInfo"), ("maxOccurs", "unbounded")],
    )?;
    writer.start("xsd:complexType", &[])?;
    writer.start("xsd:sequence", &[])?;
    writer.start(
        "xsd:element",
        &[
            ("name", "HierarchyInfo"),
            ("minOccurs", "0"),
            ("maxOccurs", "unbounded"),
        ],
    )?;
    writer.start("xsd:complexType", &[])?;
    writer.start("xsd:sequence", &[])?;
    for name in ["UName", "Caption", "LName", "LNum", "DisplayInfo"] {
        writer.empty("xsd:element", &[("name", name), ("type", "PropType")])?;
    }
    writer.end("xsd:sequence")?;
    writer.empty(
        "xsd:attribute",
        &[
            ("name", "name"),
            ("type", "xsd:string"),
            ("use", "required"),
        ],
    )?;
    writer.end("xsd:complexType")?;
    writer.end("xsd:element")?;
    writer.end("xsd:sequence")?;
    writer.empty("xsd:attribute", &[("name", "name"), ("type", "xsd:string")])?;
    writer.end("xsd:complexType")?;
    writer.end("xsd:element")?;
    writer.end("xsd:sequence")?;
    writer.end("xsd:complexType")?;
    writer.end("xsd:element")?;

    writer.start("xsd:element", &[("name", "CellInfo")])?;
    writer.start("xsd:complexType", &[])?;
    writer.start(
        "xsd:sequence",
        &[("minOccurs", "0"), ("maxOccurs", "unbounded")],
    )?;
    writer.empty(
        "xsd:any",
        &[("processContents", "lax"), ("maxOccurs", "unbounded")],
    )?;
    writer.end("xsd:sequence")?;
    writer.end("xsd:complexType")?;
    writer.end("xsd:element")?;
    writer.end("xsd:sequence")?;
    writer.end("xsd:complexType")?;

    writer.start("xsd:complexType", &[("name", "Axes")])?;
    writer.start("xsd:sequence", &[("maxOccurs", "unbounded")])?;
    writer.start("xsd:element", &[("name", "Axis")])?;
    writer.start("xsd:complexType", &[])?;
    writer.empty("xsd:element", &[("name", "Tuples"), ("type", "TuplesType")])?;
    writer.empty("xsd:attribute", &[("name", "name"), ("type", "xsd:string")])?;
    writer.end("xsd:complexType")?;
    writer.end("xsd:element")?;
    writer.end("xsd:sequence")?;
    writer.end("xsd:complexType")?;

    writer.start("xsd:complexType", &[("name", "CellData")])?;
    writer.start("xsd:sequence", &[])?;
    writer.start(
        "xsd:element",
        &[
            ("name", "Cell"),
            ("minOccurs", "0"),
            ("maxOccurs", "unbounded"),
        ],
    )?;
    writer.start("xsd:complexType", &[])?;
    writer.start("xsd:sequence", &[("maxOccurs", "unbounded")])?;
    writer.start("xsd:choice", &[])?;
    for name in [
        "Value",
        "FmtValue",
        "BackColor",
        "ForeColor",
        "FontName",
        "FontSize",
        "FontFlags",
        "FormatString",
        "Language",
        "NonEmptyBehavior",
        "SolveOrder",
        "Updateable",
        "Visible",
        "Expression",
    ] {
        writer.empty("xsd:element", &[("name", name)])?;
    }
    writer.end("xsd:choice")?;
    writer.end("xsd:sequence")?;
    writer.empty(
        "xsd:attribute",
        &[
            ("name", "CellOrdinal"),
            ("type", "xsd:unsignedInt"),
            ("use", "required"),
        ],
    )?;
    writer.end("xsd:complexType")?;
    writer.end("xsd:element")?;
    writer.end("xsd:sequence")?;
    writer.end("xsd:complexType")?;

    writer.start("xsd:element", &[("name", "root")])?;
    writer.start("xsd:complexType", &[])?;
    writer.start("xsd:sequence", &[])?;
    writer.empty("xsd:element", &[("name", "OlapInfo"), ("type", "OlapInfo")])?;
    writer.empty("xsd:element", &[("name", "Axes"), ("type", "Axes")])?;
    writer.empty("xsd:element", &[("name", "CellData"), ("type", "CellData")])?;
    writer.end("xsd:sequence")?;
    writer.end("xsd:complexType")?;
    writer.end("xsd:element")?;
    writer.end("xsd:schema")
}

fn write_mddataset(
    writer: &mut XmlWriter,
    result: &QueryResult,
    cube_name: Option<&str>,
    requested_cell_properties: &[String],
) -> Result<(), XmlaError> {
    let cell_properties = if requested_cell_properties.is_empty() {
        vec!["VALUE".into(), "FORMATTED_VALUE".into()]
    } else {
        requested_cell_properties
            .iter()
            .map(|name| name.trim().to_ascii_uppercase())
            .collect()
    };
    writer.start("OlapInfo", &[])?;
    if let Some(cube_name) = cube_name {
        writer.start("CubeInfo", &[])?;
        writer.start("Cube", &[])?;
        writer.text_element("CubeName", cube_name)?;
        writer.end("Cube")?;
        writer.end("CubeInfo")?;
    }
    writer.start("AxesInfo", &[])?;
    for (index, axis) in result.axes.iter().enumerate() {
        write_axis_info(writer, axis, &format!("Axis{index}"))?;
    }
    if let Some(slicer) = &result.slicer {
        write_axis_info(writer, slicer, "SlicerAxis")?;
    }
    writer.end("AxesInfo")?;
    writer.start("CellInfo", &[])?;
    for property in &cell_properties {
        if property == "CELL_ORDINAL" {
            continue;
        }
        let element = cell_property_name(property);
        if property == "FORMATTED_VALUE" {
            writer.empty(&element, &[("name", property), ("type", "xsd:string")])?;
        } else {
            writer.empty(&element, &[("name", property)])?;
        }
    }
    writer.end("CellInfo")?;
    writer.end("OlapInfo")?;

    writer.start("Axes", &[])?;
    for (index, axis) in result.axes.iter().enumerate() {
        write_axis(writer, axis, &format!("Axis{index}"))?;
    }
    if let Some(slicer) = &result.slicer {
        write_axis(writer, slicer, "SlicerAxis")?;
    }
    writer.end("Axes")?;

    writer.start("CellData", &[])?;
    let mut cells = result.cells.iter().collect::<Vec<_>>();
    cells.sort_by_key(|cell| cell.ordinal);
    for cell in cells {
        let ordinal = cell.ordinal.to_string();
        writer.start("Cell", &[("CellOrdinal", &ordinal)])?;
        for property in &cell_properties {
            match property.as_str() {
                "CELL_ORDINAL" => {}
                "VALUE" if !cell.value.is_null() => {
                    writer.start("Value", &[("xsi:type", scalar_xsd_type(&cell.value))])?;
                    writer.text(&scalar_text(&cell.value))?;
                    writer.end("Value")?;
                }
                "FORMATTED_VALUE" => {
                    writer.text_element("FmtValue", &cell.formatted_value)?;
                }
                "VALUE" => {}
                name => {
                    if let Some(value) = cell
                        .properties
                        .iter()
                        .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
                        .map(|(_, value)| value)
                        .filter(|value| !value.is_null())
                    {
                        writer.text_element(&cell_property_name(name), &scalar_text(value))?;
                    }
                }
            }
        }
        writer.end("Cell")?;
    }
    writer.end("CellData")
}

fn write_axis_info(writer: &mut XmlWriter, axis: &Axis, name: &str) -> Result<(), XmlaError> {
    writer.start("AxisInfo", &[("name", name)])?;
    for hierarchy in axis_hierarchies(axis) {
        writer.start("HierarchyInfo", &[("name", &hierarchy)])?;
        let qualified_hierarchy = axis
            .positions
            .iter()
            .flat_map(|position| &position.members)
            .find(|member| member.hierarchy == hierarchy)
            .map(qualified_member_hierarchy)
            .unwrap_or_else(|| quote_xmla_identifier(&hierarchy));
        for (element, property, data_type) in [
            ("UName", "MEMBER_UNIQUE_NAME", "xsd:string"),
            ("Caption", "MEMBER_CAPTION", "xsd:string"),
            ("LName", "LEVEL_UNIQUE_NAME", "xsd:string"),
            ("LNum", "LEVEL_NUMBER", "xsd:unsignedInt"),
            ("DisplayInfo", "DISPLAY_INFO", "xsd:unsignedInt"),
        ] {
            let property_name = format!("{qualified_hierarchy}.[{property}]");
            writer.empty(element, &[("name", &property_name), ("type", data_type)])?;
        }
        writer.end("HierarchyInfo")?;
    }
    writer.end("AxisInfo")
}

fn write_axis(writer: &mut XmlWriter, axis: &Axis, name: &str) -> Result<(), XmlaError> {
    writer.start("Axis", &[("name", name)])?;
    writer.start("Tuples", &[])?;
    for position in &axis.positions {
        writer.start("Tuple", &[])?;
        for member in &position.members {
            write_member(writer, member)?;
        }
        writer.end("Tuple")?;
    }
    writer.end("Tuples")?;
    writer.end("Axis")
}

fn write_member(writer: &mut XmlWriter, member: &Member) -> Result<(), XmlaError> {
    writer.start("Member", &[("Hierarchy", &member.hierarchy)])?;
    writer.text_element("UName", &member.unique_name)?;
    writer.text_element("Caption", &member.caption)?;
    writer.text_element("LName", &member_level_name(member))?;
    writer.text_element("LNum", &member_level_number(member).to_string())?;
    writer.text_element("DisplayInfo", "0")?;
    writer.end("Member")
}

fn quote_xmla_identifier(value: &str) -> String {
    format!("[{}]", value.replace(']', "]]"))
}

fn qualified_member_hierarchy(member: &Member) -> String {
    if member.hierarchy.starts_with('[') {
        member.hierarchy.clone()
    } else if member.hierarchy == member.dimension {
        quote_xmla_identifier(&member.hierarchy)
    } else {
        format!(
            "{}.{}",
            quote_xmla_identifier(&member.dimension),
            quote_xmla_identifier(&member.hierarchy)
        )
    }
}

fn member_level_name(member: &Member) -> String {
    if member.level.starts_with('[') {
        member.level.clone()
    } else {
        format!(
            "{}.{}",
            qualified_member_hierarchy(member),
            quote_xmla_identifier(&member.level)
        )
    }
}

fn member_level_number(member: &Member) -> usize {
    if member.level.eq_ignore_ascii_case("(All)")
        || member.dimension.eq_ignore_ascii_case("Measures")
    {
        return 0;
    }
    let hierarchy_segments = if member.hierarchy.starts_with('[') {
        member.hierarchy.matches('[').count()
    } else if member.hierarchy == member.dimension {
        1
    } else {
        2
    };
    member
        .unique_name
        .matches('[')
        .count()
        .saturating_sub(hierarchy_segments)
        .max(1)
}

fn axis_hierarchies(axis: &Axis) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut hierarchies = Vec::new();
    for member in axis.positions.iter().flat_map(|position| &position.members) {
        if seen.insert(member.hierarchy.clone()) {
            hierarchies.push(member.hierarchy.clone());
        }
    }
    hierarchies
}

/// Text of a value in XML Schema notation, which abbreviates infinity.
fn scalar_text(value: &ScalarValue) -> String {
    match value {
        ScalarValue::NonFinite(NonFinite::Infinity) => "INF".into(),
        ScalarValue::NonFinite(NonFinite::NegativeInfinity) => "-INF".into(),
        value => value.to_string(),
    }
}

fn scalar_xsd_type(value: &ScalarValue) -> &'static str {
    match value {
        ScalarValue::Null => "xsd:string",
        ScalarValue::Boolean(_) => "xsd:boolean",
        ScalarValue::Integer(_) => "xsd:long",
        ScalarValue::Number(_) => "xsd:decimal",
        ScalarValue::NonFinite(_) => "xsd:double",
        ScalarValue::String(_) => "xsd:string",
    }
}

fn cell_property_name(name: &str) -> String {
    match name {
        "VALUE" => "Value".into(),
        "FORMATTED_VALUE" => "FmtValue".into(),
        "BACK_COLOR" => "BackColor".into(),
        "FORE_COLOR" => "ForeColor".into(),
        "FONT_NAME" => "FontName".into(),
        "FONT_SIZE" => "FontSize".into(),
        "FONT_FLAGS" => "FontFlags".into(),
        "FORMAT_STRING" => "FormatString".into(),
        "LANGUAGE" => "Language".into(),
        "NON_EMPTY_BEHAVIOR" => "NonEmptyBehavior".into(),
        "SOLVE_ORDER" => "SolveOrder".into(),
        "UPDATEABLE" => "Updateable".into(),
        "VISIBLE" => "Visible".into(),
        "EXPRESSION" => "Expression".into(),
        name => encode_element_name(name),
    }
}

pub fn encode_element_name(name: &str) -> String {
    let mut output = String::with_capacity(name.len());
    for (index, character) in name.chars().enumerate() {
        if is_xml_name_character(character, index == 0) {
            output.push(character);
        } else {
            let mut buffer = [0u16; 2];
            for unit in character.encode_utf16(&mut buffer) {
                output.push_str(&format!("_x{unit:04x}_"));
            }
        }
    }
    output
}

fn is_xml_name_character(character: char, first: bool) -> bool {
    let base = matches!(character, ':' | 'A'..='Z' | '_' | 'a'..='z')
        || matches!(character as u32, 0xc0..=0xd6 | 0xd8..=0xf6 | 0xf8..=0x2ff
            | 0x370..=0x37d | 0x37f..=0x1fff | 0x200c..=0x200d | 0x2070..=0x218f
            | 0x2c00..=0x2fef | 0x3001..=0xd7ff | 0xf900..=0xfdcf | 0xfdf0..=0xfffd
            | 0x10000..=0xeffff);
    base || (!first && matches!(character, '-' | '.' | '0'..='9' | '\u{b7}')
        || (!first && matches!(character as u32, 0x300..=0x36f | 0x203f..=0x2040)))
}

fn sanitize_xml(value: &str) -> Cow<'_, str> {
    if value.chars().all(valid_xml_character) {
        return Cow::Borrowed(value);
    }
    Cow::Owned(
        value
            .chars()
            .map(|character| {
                if valid_xml_character(character) {
                    character
                } else {
                    '\u{fffd}'
                }
            })
            .collect(),
    )
}

fn valid_xml_character(character: char) -> bool {
    matches!(character, '\u{9}' | '\u{a}' | '\u{d}')
        || matches!(character as u32, 0x20..=0xd7ff | 0xe000..=0xfffd | 0x10000..=0x10ffff)
}
