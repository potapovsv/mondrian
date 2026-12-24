use mondrian_xmla::{
    Column, ColumnType, DiscoverRequest, ExecuteRequest, ExecuteResult, Row, Rowset, XmlaEngine,
    XmlaHttpConfig, serve_with_shutdown,
};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

#[derive(Default)]
struct MockEngine {
    calls: AtomicUsize,
}

#[async_trait::async_trait]
impl XmlaEngine for MockEngine {
    async fn discover(&self, _: DiscoverRequest) -> mondrian::Result<Rowset> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut rowset = Rowset::new(vec![Column::new("Name", ColumnType::String)]);
        let mut row = Row::default();
        row.insert("Name", "HTTP & XML".to_owned());
        rowset.push(row);
        Ok(rowset)
    }

    async fn execute(&self, _: ExecuteRequest) -> mondrian::Result<ExecuteResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ExecuteResult::Empty)
    }
}

struct TestServer {
    address: SocketAddr,
    engine: Arc<MockEngine>,
    shutdown: Option<oneshot::Sender<()>>,
    task: JoinHandle<std::io::Result<()>>,
}

impl TestServer {
    async fn start(max_body_bytes: usize) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let engine = Arc::new(MockEngine::default());
        let (shutdown, receiver) = oneshot::channel();
        let server_engine = engine.clone();
        let task = tokio::spawn(serve_with_shutdown(
            listener,
            server_engine,
            XmlaHttpConfig { max_body_bytes },
            async move {
                let _ = receiver.await;
            },
        ));
        Self {
            address,
            engine,
            shutdown: Some(shutdown),
            task,
        }
    }

    async fn post(&self, body: &[u8], content_type: &str) -> RawResponse {
        post(self.address, body, content_type).await
    }

    async fn stop(mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        self.task.await.unwrap().unwrap();
    }
}

struct RawResponse {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl RawResponse {
    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }

    fn content_type(&self) -> Option<&str> {
        self.headers.get("content-type").map(String::as_str)
    }
}

async fn post(address: SocketAddr, body: &[u8], content_type: &str) -> RawResponse {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let headers = format!(
        "POST /xmla HTTP/1.1\r\nHost: {address}\r\nContent-Type: {content_type}\r\nSOAPAction: \"urn:schemas-microsoft-com:xml-analysis:Discover\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(headers.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    parse_response(response)
}

fn parse_response(response: Vec<u8>) -> RawResponse {
    let header_end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("HTTP headers terminator");
    let head = std::str::from_utf8(&response[..header_end]).unwrap();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse().ok())
        .expect("HTTP status");
    let headers = lines
        .map(|line| {
            let (name, value) = line.split_once(':').expect("HTTP header");
            (name.to_ascii_lowercase(), value.trim().to_owned())
        })
        .collect::<BTreeMap<_, _>>();
    let body = &response[header_end + 4..];
    let body = if headers
        .get("transfer-encoding")
        .is_some_and(|value| value.eq_ignore_ascii_case("chunked"))
    {
        decode_chunked(body)
    } else {
        body.to_vec()
    };
    RawResponse {
        status,
        headers,
        body,
    }
}

fn decode_chunked(mut input: &[u8]) -> Vec<u8> {
    let mut output = Vec::new();
    loop {
        let line_end = input
            .windows(2)
            .position(|window| window == b"\r\n")
            .expect("chunk size terminator");
        let size = std::str::from_utf8(&input[..line_end])
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let size = usize::from_str_radix(size, 16).unwrap();
        input = &input[line_end + 2..];
        if size == 0 {
            break;
        }
        output.extend_from_slice(&input[..size]);
        input = &input[size + 2..];
    }
    output
}

fn discover() -> String {
    session_discover("")
}

fn session_discover(header: &str) -> String {
    format!(
        r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
      <s:Header>{header}</s:Header>
      <s:Body><Discover xmlns="urn:schemas-microsoft-com:xml-analysis">
        <RequestType>DBSCHEMA_CATALOGS</RequestType>
        <Restrictions><RestrictionList/></Restrictions>
        <Properties><PropertyList><Content>Data</Content></PropertyList></Properties>
      </Discover></s:Body>
    </s:Envelope>"#
    )
}

fn session_id(response: &str) -> String {
    let start = response.find("SessionId=\"").unwrap() + "SessionId=\"".len();
    let end = response[start..].find('"').unwrap() + start;
    response[start..end].to_owned()
}

#[tokio::test]
async fn posts_real_soap_request_to_mock_engine() {
    let server = TestServer::start(16 * 1024).await;
    let response = server
        .post(discover().as_bytes(), "text/xml; charset=utf-8")
        .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.content_type(), Some("text/xml; charset=utf-8"));
    assert!(response.text().contains("<DiscoverResponse"));
    assert!(response.text().contains("<Name>HTTP &amp; XML</Name>"));
    assert_eq!(server.engine.calls.load(Ordering::SeqCst), 1);
    server.stop().await;
}

#[tokio::test]
async fn malformed_and_dtd_requests_return_http_200_xmla_faults() {
    let server = TestServer::start(16 * 1024).await;
    let malformed = "<not-xml";
    let dtd = r#"<!DOCTYPE s:Envelope [<!ENTITY xxe SYSTEM "https://example.invalid/x">]>
      <s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body/></s:Envelope>"#;
    for request in [malformed, dtd] {
        let response = server.post(request.as_bytes(), "text/xml").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.content_type(), Some("text/xml; charset=utf-8"));
        assert!(response.text().contains("SOAP-ENV:Fault"));
        assert!(response.text().contains("00USMC02"));
    }
    assert_eq!(server.engine.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

#[tokio::test]
async fn oversized_body_returns_413_without_dispatch() {
    let server = TestServer::start(64).await;
    let response = server.post(discover().as_bytes(), "text/xml").await;
    assert_eq!(response.status, 413);
    assert_eq!(server.engine.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

#[tokio::test]
async fn unsupported_content_type_returns_415_without_dispatch() {
    let server = TestServer::start(16 * 1024).await;
    let response = server.post(discover().as_bytes(), "application/json").await;
    assert_eq!(response.status, 415);
    assert_eq!(server.engine.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

#[tokio::test]
async fn http_server_manages_full_soap_session_lifecycle() {
    let server = TestServer::start(16 * 1024).await;
    let begin = session_discover(
        r#"<BeginSession xmlns="urn:schemas-microsoft-com:xml-analysis" s:mustUnderstand="1"/>"#,
    );
    let response = server.post(begin.as_bytes(), "text/xml").await;
    assert_eq!(response.status, 200);
    let id = session_id(response.text());

    let continue_request = session_discover(&format!(
        r#"<Session xmlns="urn:schemas-microsoft-com:xml-analysis" SessionId="{id}" s:mustUnderstand="1"/>"#
    ));
    let response = server.post(continue_request.as_bytes(), "text/xml").await;
    assert_eq!(response.status, 200);
    assert_eq!(session_id(response.text()), id);

    let end = session_discover(&format!(
        r#"<EndSession xmlns="urn:schemas-microsoft-com:xml-analysis" SessionId="{id}" s:mustUnderstand="1"/>"#
    ));
    let response = server.post(end.as_bytes(), "text/xml").await;
    assert_eq!(response.status, 200);
    assert_eq!(session_id(response.text()), id);

    let response = server.post(continue_request.as_bytes(), "text/xml").await;
    assert_eq!(response.status, 200);
    assert!(response.text().contains("SOAP-ENV:Client.00HSHB01"));
    assert_eq!(server.engine.calls.load(Ordering::SeqCst), 3);
    server.stop().await;
}
