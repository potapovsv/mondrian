use crate::test_xml::{assert_canonical_eq, element_fragment};
use crate::*;
use mondrian::{Axis, AxisOrdinal, Cell, Member, Position};
use quick_xml::NsReader;
use quick_xml::events::Event;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

#[derive(Default)]
struct TestEngine {
    requests: Mutex<Vec<XmlaRequest>>,
}

impl TestEngine {
    fn requests(&self) -> std::sync::MutexGuard<'_, Vec<XmlaRequest>> {
        self.requests.lock().expect("test request lock")
    }
}

#[async_trait::async_trait]
impl XmlaEngine for TestEngine {
    async fn discover(&self, request: DiscoverRequest) -> mondrian::Result<Rowset> {
        let catalog = request
            .restrictions
            .get("CATALOG_NAME")
            .and_then(|values| values.first())
            .cloned()
            .unwrap_or_else(|| "FoodMart & <default>".into());
        self.requests
            .lock()
            .unwrap()
            .push(XmlaRequest::Discover(request));

        let mut rowset = Rowset::new(vec![
            Column::new("CATALOG_NAME", ColumnType::String),
            Column::new("DESCRIPTION", ColumnType::String).nullable(true),
        ]);
        let mut row = Row::default();
        row.insert("CATALOG_NAME", catalog);
        row.insert("DESCRIPTION", "A \"quoted\" & <description>".to_owned());
        rowset.push(row);
        Ok(rowset)
    }

    async fn execute(&self, request: ExecuteRequest) -> mondrian::Result<ExecuteResult> {
        let statement = request.statement().unwrap_or_default().to_owned();
        let tabular = request.properties.get("Format").map(String::as_str) == Some("Tabular");
        self.requests
            .lock()
            .unwrap()
            .push(XmlaRequest::Execute(request));

        if statement == "FAIL" {
            return Err(mondrian::Error::Database(
                "bad <query> & \"credentials\"".into(),
            ));
        }
        if statement == "EMPTY" {
            return Ok(ExecuteResult::Empty);
        }
        if tabular {
            let mut rowset = Rowset::new(vec![Column::new("Unit Sales", ColumnType::Decimal)]);
            let mut row = Row::default();
            row.insert("Unit Sales", "12.5 & <ok>".to_owned());
            rowset.push(row);
            return Ok(rowset.into());
        }

        let member = Member {
            unique_name: "[Customers].[A&B]".into(),
            caption: "A <B> & \"C\"".into(),
            dimension: "Customers".into(),
            hierarchy: "[Customers]".into(),
            level: "[Customers].[Name]".into(),
        };
        Ok(QueryResult {
            axes: vec![Axis {
                ordinal: AxisOrdinal::Columns,
                positions: vec![Position {
                    members: vec![member],
                }],
            }],
            slicer: None,
            cells: vec![Cell {
                ordinal: 0,
                value: ScalarValue::Integer(42),
                formatted_value: "42 & <answer>".into(),
                properties: BTreeMap::new(),
            }],
        }
        .into())
    }
}

fn discover_xml() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8"?>
<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/">
  <soap:Header>
    <Security xmlns="http://schemas.xmlsoap.org/ws/2002/04/secext">
      <UsernameToken>
        <Username>user &amp; admin</Username>
        <Password Type="PasswordText">p&amp;&lt;word</Password>
      </UsernameToken>
    </Security>
    <Session xmlns="urn:schemas-microsoft-com:xml-analysis"
             SessionId="session&amp;7" soap:mustUnderstand="1"/>
  </soap:Header>
  <soap:Body>
    <xa:Discover xmlns:xa="urn:schemas-microsoft-com:xml-analysis">
      <xa:RequestType>DBSCHEMA_CATALOGS</xa:RequestType>
      <xa:Restrictions>
        <xa:RestrictionList>
          <xa:CATALOG_NAME>
            <xa:Value>FoodMart</xa:Value>
            <xa:Value>FoodMart &amp; Two</xa:Value>
          </xa:CATALOG_NAME>
        </xa:RestrictionList>
      </xa:Restrictions>
      <xa:Properties>
        <xa:PropertyList>
          <xa:Catalog>FoodMart</xa:Catalog>
          <xa:Format>Tabular</xa:Format>
          <xa:Content>SchemaData</xa:Content>
        </xa:PropertyList>
      </xa:Properties>
    </xa:Discover>
  </soap:Body>
</soap:Envelope>"#
}

fn execute_xml(statement: &str, format: &str, content: &str) -> String {
    format!(
        r#"<soapenv:Envelope xmlns:soapenv="http://schemas.xmlsoap.org/soap/envelope/">
  <soapenv:Body>
    <Execute xmlns="urn:schemas-microsoft-com:xml-analysis">
      <Command><Statement>{statement}</Statement></Command>
      <Properties><PropertyList>
        <Catalog>FoodMart</Catalog>
        <Format>{format}</Format>
        <Content>{content}</Content>
        <LocaleIdentifier>1033</LocaleIdentifier>
      </PropertyList></Properties>
      <Parameters><Parameter><Name>region</Name><Value>West &amp; Central</Value></Parameter></Parameters>
    </Execute>
  </soapenv:Body>
</soapenv:Envelope>"#
    )
}

fn assert_well_formed(xml: &str) {
    let mut reader = NsReader::from_str(xml);
    loop {
        match reader.read_resolved_event() {
            Ok((_, Event::Eof)) => break,
            Ok(_) => {}
            Err(error) => panic!("response is not well-formed XML: {error}\n{xml}"),
        }
    }
}

#[test]
fn parses_discover_headers_properties_restrictions_and_namespaces() {
    let parsed = parse(discover_xml()).expect("valid Discover request");
    let XmlaRequest::Discover(request) = parsed else {
        panic!("expected Discover");
    };
    assert_eq!(request.request_type, "DBSCHEMA_CATALOGS");
    assert_eq!(request.properties.catalog(), Some("FoodMart"));
    assert_eq!(request.properties.locale_identifier(), None);
    assert_eq!(request.properties.content().unwrap(), Content::SchemaData);
    assert_eq!(
        request.restrictions["CATALOG_NAME"],
        ["FoodMart", "FoodMart & Two"]
    );
    assert_eq!(request.context.username.as_deref(), Some("user & admin"));
    assert_eq!(request.context.password.as_deref(), Some("p&<word"));
    assert_eq!(
        request.context.session,
        Some(SessionHeader {
            action: SessionAction::Continue,
            id: Some("session&7".into()),
        })
    );
}

#[tokio::test]
async fn discover_dispatches_through_engine_and_serializes_rowset() {
    let engine = TestEngine::default();
    let response = handle(discover_xml(), &engine).await;
    assert_well_formed(&response);
    assert_eq!(engine.requests().len(), 1);
    assert!(response.contains("<SOAP-ENV:Envelope"));
    assert!(
        response.contains("<DiscoverResponse xmlns=\"urn:schemas-microsoft-com:xml-analysis\">")
    );
    assert!(response.contains("<root xmlns=\"urn:schemas-microsoft-com:xml-analysis:rowset\""));
    assert!(response.contains("targetNamespace=\"urn:schemas-microsoft-com:xml-analysis:rowset\""));
    assert!(response.contains("<row><CATALOG_NAME>FoodMart</CATALOG_NAME>"));
    assert!(
        response.contains("A &quot;quoted&quot; &amp; &lt;description&gt;"),
        "{response}"
    );
    assert!(response.contains("<Session SessionId=\"session&amp;7\""));
    assert!(!response.contains("SOAP-ENV:Fault"));
}

#[tokio::test]
async fn execute_dispatches_statement_and_serializes_mddataset() {
    let engine = TestEngine::default();
    let request = execute_xml(
        "SELECT {[Customers].[A&amp;B]} ON COLUMNS FROM Sales",
        "Multidimensional",
        "SchemaData",
    );
    let response = handle(&request, &engine).await;
    assert_well_formed(&response);
    assert_eq!(engine.requests().len(), 1);

    let requests = engine.requests();
    let XmlaRequest::Execute(executed) = &requests[0] else {
        panic!("expected Execute");
    };
    assert_eq!(
        executed.statement(),
        Some("SELECT {[Customers].[A&B]} ON COLUMNS FROM Sales")
    );
    assert_eq!(executed.parameters["region"], "West & Central");
    drop(requests);

    assert!(
        response.contains("<ExecuteResponse xmlns=\"urn:schemas-microsoft-com:xml-analysis\">")
    );
    assert!(response.contains("urn:schemas-microsoft-com:xml-analysis:mddataset"));
    assert!(response.contains("<OlapInfo><AxesInfo>"));
    assert!(response.contains("<UName>[Customers].[A&amp;B]</UName>"));
    assert!(
        response.contains("<Caption>A &lt;B&gt; &amp; &quot;C&quot;</Caption>"),
        "{response}"
    );
    assert!(response.contains("<Value xsi:type=\"xsd:long\">42</Value>"));
    assert!(response.contains("<FmtValue>42 &amp; &lt;answer&gt;</FmtValue>"));
}

#[tokio::test]
async fn execute_serializes_tabular_rows_and_encodes_column_names() {
    let engine = TestEngine::default();
    let response = handle(
        &execute_xml("DRILLTHROUGH SELECT", "Tabular", "Data"),
        &engine,
    )
    .await;
    assert_well_formed(&response);
    assert!(response.contains("urn:schemas-microsoft-com:xml-analysis:rowset"));
    assert!(response.contains("<Unit_x0020_Sales>12.5 &amp; &lt;ok&gt;</Unit_x0020_Sales>"));
    assert!(!response.contains("xsd:schema"));
}

#[test]
fn content_controls_schema_and_data() {
    let rowset = Rowset::new(vec![Column::new("Name", ColumnType::String)]);
    let schema = serialize_discover_response(&rowset, Content::Schema).unwrap();
    assert!(schema.contains("xsd:schema"));
    assert!(!schema.contains("<row>"));

    let data = serialize_discover_response(&rowset, Content::Data).unwrap();
    assert!(!data.contains("xsd:schema"));

    let none = serialize_execute_response(&ExecuteResult::Empty, Content::None).unwrap();
    assert!(none.contains("urn:schemas-microsoft-com:xml-analysis:empty"));
    assert!(!none.contains("xsd:schema"));
}

#[test]
fn malformed_xml_is_a_typed_error_and_soap_fault() {
    let malformed =
        r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body>"#;
    assert!(matches!(parse(malformed), Err(XmlaError::MalformedXml(_))));
    let fault = soap_fault(&parse(malformed).unwrap_err());
    assert_well_formed(&fault);
    assert!(fault.contains("SOAP-ENV:Client.00USMC02"));
    assert!(fault.contains("ErrorCode=\"00USMC02\""));
}

#[tokio::test]
async fn dtd_and_external_entities_are_rejected_without_dispatch() {
    let request = r#"<!DOCTYPE soap:Envelope [
  <!ENTITY xxe SYSTEM "https://example.invalid/entity">
]>
<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/">
  <soap:Body><Discover xmlns="urn:schemas-microsoft-com:xml-analysis">
    <RequestType>&xxe;</RequestType><Restrictions/><Properties/>
  </Discover></soap:Body>
</soap:Envelope>"#;
    assert!(matches!(parse(request), Err(XmlaError::DtdForbidden)));
    let engine = TestEngine::default();
    let response = handle(request, &engine).await;
    assert!(engine.requests().is_empty());
    assert!(response.contains("SOAP-ENV:Fault"));
    assert!(response.contains("DTD and external entities are not allowed"));
    assert!(!response.contains("example.invalid/entity</RequestType>"));
}

#[tokio::test]
async fn unknown_mandatory_header_returns_must_understand_fault() {
    let request = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
<s:Header><Unknown xmlns="urn:schemas-microsoft-com:xml-analysis" s:mustUnderstand="1"/></s:Header>
<s:Body><Discover xmlns="urn:schemas-microsoft-com:xml-analysis">
<RequestType>DBSCHEMA_CATALOGS</RequestType><Restrictions/><Properties/>
</Discover></s:Body></s:Envelope>"#;
    let engine = TestEngine::default();
    let response = handle(request, &engine).await;
    assert!(response.contains("SOAP-ENV:MustUnderstand.00HSHA01"));
    assert!(engine.requests().is_empty());
}

#[tokio::test]
async fn engine_error_becomes_escaped_soap_fault() {
    let engine = TestEngine::default();
    let response = handle(
        &execute_xml("FAIL", "Multidimensional", "SchemaData"),
        &engine,
    )
    .await;
    assert_well_formed(&response);
    assert!(response.contains("<SOAP-ENV:Fault>"));
    assert!(response.contains("SOAP-ENV:Server.00HSBD02"));
    assert!(response.contains("<faultactor>Mondrian</faultactor>"));
    assert!(response.contains("ErrorCode=\"00HSBD02\""));
    assert!(
        response.contains("bad &lt;query&gt; &amp; &quot;credentials&quot;"),
        "{response}"
    );
    assert!(!response.contains("bad <query>"));
    assert!(!response.contains("ExecuteResponse"));
}

#[tokio::test]
async fn missing_required_rowset_value_becomes_fault() {
    struct InvalidEngine;

    #[async_trait::async_trait]
    impl XmlaEngine for InvalidEngine {
        async fn discover(&self, _: DiscoverRequest) -> mondrian::Result<Rowset> {
            let mut rowset = Rowset::new(vec![Column::new("Required", ColumnType::String)]);
            rowset.push(Row::default());
            Ok(rowset)
        }

        async fn execute(&self, _: ExecuteRequest) -> mondrian::Result<ExecuteResult> {
            unreachable!()
        }
    }

    let response = handle(discover_xml(), &InvalidEngine).await;
    assert_well_formed(&response);
    assert!(response.contains("SOAP-ENV:Client.00HSBB16"));
    assert!(response.contains("value required for non-nullable column Required"));
}

#[test]
fn invalid_method_namespace_is_rejected() {
    let request = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body>
<Discover xmlns="urn:not-xml-analysis"><RequestType>DBSCHEMA_CATALOGS</RequestType>
<Restrictions/><Properties/></Discover></s:Body></s:Envelope>"#;
    assert!(matches!(parse(request), Err(XmlaError::InvalidBody(_))));
}

fn session_soap(header: &str) -> String {
    format!(
        r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
          <s:Header>{header}</s:Header>
          <s:Body><Discover xmlns="urn:schemas-microsoft-com:xml-analysis">
            <RequestType>DBSCHEMA_CATALOGS</RequestType>
            <Restrictions/><Properties><PropertyList><Content>Data</Content></PropertyList></Properties>
          </Discover></s:Body>
        </s:Envelope>"#
    )
}

fn response_session_id(response: &str) -> String {
    let start = response.find("SessionId=\"").unwrap() + "SessionId=\"".len();
    let end = response[start..].find('"').unwrap() + start;
    response[start..end].to_owned()
}

#[derive(Clone)]
struct ManualClock {
    now: Arc<Mutex<SystemTime>>,
}

impl ManualClock {
    fn new() -> Self {
        Self {
            now: Arc::new(Mutex::new(SystemTime::UNIX_EPOCH)),
        }
    }

    fn advance(&self, duration: Duration) {
        let mut now = self.now.lock().unwrap();
        *now += duration;
    }
}

impl SessionClock for ManualClock {
    fn now(&self) -> SystemTime {
        *self.now.lock().unwrap()
    }
}

#[tokio::test]
async fn soap_session_lifecycle_returns_headers_and_cleans_up() {
    let engine = TestEngine::default();
    let sessions = SessionManager::new(Duration::from_secs(60));
    let begin = session_soap(
        r#"<BeginSession xmlns="urn:schemas-microsoft-com:xml-analysis" s:mustUnderstand="1"/>"#,
    );
    let response = handle_with_sessions(&begin, &engine, &sessions).await;
    assert_well_formed(&response);
    assert!(!response.contains("SOAP-ENV:Fault"), "{response}");
    let id = response_session_id(&response);
    assert_eq!(
        uuid::Uuid::parse_str(&id).unwrap().get_version(),
        Some(uuid::Version::Random)
    );
    assert_eq!(sessions.session_count(), 1);
    assert_eq!(
        engine.requests()[0]
            .context()
            .session
            .as_ref()
            .unwrap()
            .id
            .as_deref(),
        Some(id.as_str())
    );

    let continue_request = session_soap(&format!(
        r#"<Session xmlns="urn:schemas-microsoft-com:xml-analysis" SessionId="{id}" s:mustUnderstand="1"/>"#
    ));
    let response = handle_with_sessions(&continue_request, &engine, &sessions).await;
    assert_eq!(response_session_id(&response), id);
    assert!(!response.contains("SOAP-ENV:Fault"));

    let end = session_soap(&format!(
        r#"<EndSession xmlns="urn:schemas-microsoft-com:xml-analysis" SessionId="{id}" s:mustUnderstand="1"/>"#
    ));
    let response = handle_with_sessions(&end, &engine, &sessions).await;
    assert_eq!(response_session_id(&response), id);
    assert!(!response.contains("SOAP-ENV:Fault"));
    assert_eq!(sessions.session_count(), 0);
    assert_eq!(engine.requests().len(), 3);

    let response = handle_with_sessions(&continue_request, &engine, &sessions).await;
    assert!(response.contains("SOAP-ENV:Client.00HSHB01"));
    assert!(response.contains("unknown XML/A session"));
    assert_eq!(engine.requests().len(), 3);
}

#[tokio::test]
async fn expired_and_unknown_sessions_are_typed_faults_without_sleeping() {
    let engine = TestEngine::default();
    let clock = Arc::new(ManualClock::new());
    let sessions = SessionManager::with_clock(Duration::from_secs(30), clock.clone());
    let begin = session_soap(
        r#"<BeginSession xmlns="urn:schemas-microsoft-com:xml-analysis" s:mustUnderstand="1"/>"#,
    );
    let response = handle_with_sessions(&begin, &engine, &sessions).await;
    let id = response_session_id(&response);
    let continue_request = session_soap(&format!(
        r#"<Session xmlns="urn:schemas-microsoft-com:xml-analysis" SessionId="{id}" s:mustUnderstand="1"/>"#
    ));
    clock.advance(Duration::from_secs(31));
    let response = handle_with_sessions(&continue_request, &engine, &sessions).await;
    assert!(response.contains("SOAP-ENV:Client.00HSHB01"));
    assert!(response.contains("expired XML/A session"));
    assert_eq!(sessions.session_count(), 0);

    let unknown = session_soap(
        r#"<Session xmlns="urn:schemas-microsoft-com:xml-analysis" SessionId="unknown" s:mustUnderstand="1"/>"#,
    );
    let response = handle_with_sessions(&unknown, &engine, &sessions).await;
    assert!(response.contains("SOAP-ENV:Client.00HSHB01"));
    assert!(response.contains("unknown XML/A session"));
    assert_eq!(engine.requests().len(), 1);
}

#[test]
fn excel_2007_mddataset_fragments_match_original_golden_xml() {
    let member = Member {
        unique_name: "[Measures].[Unit Sales]".into(),
        caption: "Unit Sales".into(),
        dimension: "Measures".into(),
        hierarchy: "Measures".into(),
        level: "MeasuresLevel".into(),
    };
    let result = MddatasetResult {
        result: QueryResult {
            axes: vec![],
            slicer: Some(Axis {
                ordinal: AxisOrdinal::Slicer,
                positions: vec![Position {
                    members: vec![member],
                }],
            }),
            cells: vec![Cell {
                ordinal: 0,
                value: ScalarValue::Integer(266773),
                formatted_value: "266,773".into(),
                properties: BTreeMap::from([(
                    "FORMAT_STRING".into(),
                    ScalarValue::String("Standard".into()),
                )]),
            }],
        },
        cube_name: Some("Sales".into()),
        cell_properties: [
            "VALUE",
            "FORMAT_STRING",
            "LANGUAGE",
            "BACK_COLOR",
            "FORE_COLOR",
            "FONT_FLAGS",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
    };
    let actual =
        serialize_execute_response(&ExecuteResult::Mddataset(result), Content::Data).unwrap();
    assert_canonical_eq(
        element_fragment(&actual, "CubeInfo"),
        r#"<CubeInfo><Cube><CubeName>Sales</CubeName></Cube></CubeInfo>"#,
    );
    assert_canonical_eq(
        element_fragment(&actual, "CellInfo"),
        r#"<CellInfo>
            <Value name="VALUE"/>
            <FormatString name="FORMAT_STRING"/>
            <Language name="LANGUAGE"/>
            <BackColor name="BACK_COLOR"/>
            <ForeColor name="FORE_COLOR"/>
            <FontFlags name="FONT_FLAGS"/>
        </CellInfo>"#,
    );
    assert_canonical_eq(
        element_fragment(&actual, "Member"),
        r#"<Member Hierarchy="Measures">
            <UName>[Measures].[Unit Sales]</UName>
            <Caption>Unit Sales</Caption>
            <LName>[Measures].[MeasuresLevel]</LName>
            <LNum>0</LNum>
            <DisplayInfo>0</DisplayInfo>
        </Member>"#,
    );
    assert!(actual.contains("<FormatString>Standard</FormatString>"));
    assert!(!element_fragment(&actual, "Cell").contains("FmtValue"));
}

#[test]
fn duplicate_statement_uses_original_error_fault_code() {
    let request = r#"<Envelope xmlns="http://schemas.xmlsoap.org/soap/envelope/">
      <Body><Execute xmlns="urn:schemas-microsoft-com:xml-analysis">
        <Command><Statement/><Statement/></Command>
        <Properties><PropertyList><LocaleIdentifier>1033</LocaleIdentifier></PropertyList></Properties>
      </Execute></Body>
    </Envelope>"#;
    let error = parse(request).unwrap_err();
    assert!(matches!(error, XmlaError::InvalidStatement(_)));
    let fault = soap_fault(&error);
    assert!(fault.contains("SOAP-ENV:Client.00HSBB10"));
}

#[tokio::test]
async fn invalid_drillthrough_options_use_original_fault_code() {
    let engine = TestEngine::default();
    for statement in [
        "DRILLTHROUGH MAXROWS -1000 SELECT {[Customers].[USA]} ON 0 FROM Sales",
        "DRILLTHROUGH MAXROWS 1000 FIRSTROWSET -200 SELECT {[Customers].[USA]} ON 0 FROM Sales",
        "SELECT {[Customers].[USA]} ON 0 FROM Sales DRILLTHROUGH MAXROWS 1000 FIRSTROWSET 200",
    ] {
        let response = handle(&execute_xml(statement, "Tabular", "Data"), &engine).await;
        assert!(response.contains("SOAP-ENV:Client.00HSBE02"), "{response}");
        assert!(response.contains("XMLA Drill Through format error"));
    }
    assert!(engine.requests().is_empty());
}

#[tokio::test]
async fn content_full_is_schema_data() {
    let engine = TestEngine::default();
    let request = discover_xml().replace(
        "<xa:Content>SchemaData</xa:Content>",
        "<xa:Content>Full</xa:Content>",
    );
    let response = handle(&request, &engine).await;
    assert!(!response.contains("SOAP-ENV:Fault"), "{response}");
    assert!(response.contains("xsd:schema"));
    assert!(response.contains("<row>"));
}

#[test]
fn infinite_cells_use_xml_schema_notation() {
    let result = MddatasetResult {
        result: QueryResult {
            axes: vec![],
            slicer: None,
            cells: vec![Cell {
                ordinal: 0,
                value: ScalarValue::NonFinite(mondrian::NonFinite::Infinity),
                formatted_value: "Infinity".into(),
                properties: BTreeMap::new(),
            }],
        },
        cube_name: Some("Sales".into()),
        cell_properties: vec!["VALUE".into(), "FORMATTED_VALUE".into()],
    };
    let actual =
        serialize_execute_response(&ExecuteResult::Mddataset(result), Content::Data).unwrap();
    assert!(
        actual.contains(r#"<Value xsi:type="xsd:double">INF</Value>"#),
        "{actual}"
    );
    assert!(actual.contains("<FmtValue>Infinity</FmtValue>"), "{actual}");
}
