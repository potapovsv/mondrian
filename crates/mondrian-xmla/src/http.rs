use crate::{SessionManager, XmlaEngine, XmlaError, handle_with_sessions, soap_fault};
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use std::future::Future;
use std::sync::Arc;
use tokio::net::TcpListener;

pub const DEFAULT_MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
pub const XML_CONTENT_TYPE: &str = "text/xml; charset=utf-8";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct XmlaHttpConfig {
    pub max_body_bytes: usize,
}

impl Default for XmlaHttpConfig {
    fn default() -> Self {
        Self {
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        }
    }
}

pub fn router<E>(engine: Arc<E>) -> Router
where
    E: XmlaEngine + 'static,
{
    router_with_config(engine, XmlaHttpConfig::default())
}

pub fn router_with_config<E>(engine: Arc<E>, config: XmlaHttpConfig) -> Router
where
    E: XmlaEngine + 'static,
{
    router_with_config_and_sessions(engine, config, SessionManager::default())
}

pub fn router_with_config_and_sessions<E>(
    engine: Arc<E>,
    config: XmlaHttpConfig,
    sessions: SessionManager,
) -> Router
where
    E: XmlaEngine + 'static,
{
    Router::new()
        .route("/xmla", post(post_xmla::<E>))
        .layer(DefaultBodyLimit::max(config.max_body_bytes))
        .with_state(Arc::new(HttpState { engine, sessions }))
}

struct HttpState<E> {
    engine: Arc<E>,
    sessions: SessionManager,
}

pub async fn serve<E>(
    listener: TcpListener,
    engine: Arc<E>,
    config: XmlaHttpConfig,
) -> std::io::Result<()>
where
    E: XmlaEngine + 'static,
{
    serve_with_shutdown(listener, engine, config, shutdown_signal()).await
}

pub async fn serve_with_shutdown<E, F>(
    listener: TcpListener,
    engine: Arc<E>,
    config: XmlaHttpConfig,
    shutdown: F,
) -> std::io::Result<()>
where
    E: XmlaEngine + 'static,
    F: Future<Output = ()> + Send + 'static,
{
    serve_with_shutdown_and_sessions(
        listener,
        engine,
        config,
        SessionManager::default(),
        shutdown,
    )
    .await
}

pub async fn serve_with_shutdown_and_sessions<E, F>(
    listener: TcpListener,
    engine: Arc<E>,
    config: XmlaHttpConfig,
    sessions: SessionManager,
    shutdown: F,
) -> std::io::Result<()>
where
    E: XmlaEngine + 'static,
    F: Future<Output = ()> + Send + 'static,
{
    axum::serve(
        listener,
        router_with_config_and_sessions(engine, config, sessions),
    )
    .with_graceful_shutdown(shutdown)
    .await
}

async fn post_xmla<E>(
    State(state): State<Arc<HttpState<E>>>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response
where
    E: XmlaEngine + 'static,
{
    if !is_text_xml(&headers) {
        return (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "expected Content-Type: text/xml",
        )
            .into_response();
    }
    let body = match body {
        Ok(body) => body,
        Err(rejection) => return rejection.into_response(),
    };
    let body = match String::from_utf8(body.to_vec()) {
        Ok(body) => body,
        Err(error) => {
            return xml_response(soap_fault(&XmlaError::MalformedXml(format!(
                "SOAP body is not valid UTF-8: {error}"
            ))));
        }
    };
    xml_response(handle_with_sessions(&body, state.engine.as_ref(), &state.sessions).await)
}

fn is_text_xml(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("text/xml"))
}

fn xml_response(xml: String) -> Response {
    let mut response = (StatusCode::OK, xml).into_response();
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(XML_CONTENT_TYPE));
    response
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let terminate = async {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut signal) => {
                    signal.recv().await;
                }
                Err(_) => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
