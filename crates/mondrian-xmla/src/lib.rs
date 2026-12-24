#![forbid(unsafe_code)]

pub mod constants;
mod engine;
mod error;
mod http;
mod model;
mod parser;
mod response;
mod rolap;
mod session;

pub use engine::XmlaEngine;
pub use error::{EngineOperation, FaultCode, XmlaError};
pub use http::{
    DEFAULT_MAX_BODY_BYTES, XML_CONTENT_TYPE, XmlaHttpConfig, router, router_with_config,
    router_with_config_and_sessions, serve, serve_with_shutdown, serve_with_shutdown_and_sessions,
};
pub use model::{
    AlterCommand, Column, ColumnType, Content, DiscoverRequest, ExecuteCommand, ExecuteRequest,
    ExecuteResult, Format, MddatasetResult, PropertyList, RequestContext, Row, Rowset,
    SessionAction, SessionHeader, XmlaRequest,
};
pub use mondrian::{ConnectionConfig, QueryResult, ScalarValue};
pub use parser::parse;
pub use response::{
    encode_element_name, serialize_discover_response, serialize_execute_response, soap_fault,
};
pub use rolap::{RolapEngine, query_result_to_tabular};
pub use session::{DEFAULT_SESSION_TIMEOUT, SessionClock, SessionManager};

use response::{envelope, response_session};
use session::establish_session;

pub type Result<T> = std::result::Result<T, XmlaError>;

pub async fn handle<E>(soap_body: &str, engine: &E) -> String
where
    E: XmlaEngine + ?Sized,
{
    let result = dispatch(soap_body, engine)
        .await
        .and_then(|(body, session)| envelope(&body, response_session(session.as_ref())));
    match result {
        Ok(response) => response,
        Err(error) => soap_fault(&error),
    }
}

pub async fn handle_with_sessions<E>(
    soap_body: &str,
    engine: &E,
    sessions: &SessionManager,
) -> String
where
    E: XmlaEngine + ?Sized,
{
    let result = dispatch_with_sessions(soap_body, engine, sessions)
        .await
        .and_then(|(body, session)| envelope(&body, session.as_ref()));
    match result {
        Ok(response) => response,
        Err(error) => soap_fault(&error),
    }
}

async fn dispatch<E>(soap_body: &str, engine: &E) -> Result<(String, Option<SessionHeader>)>
where
    E: XmlaEngine + ?Sized,
{
    let request = parse(soap_body)?;
    let session = request.context().session.clone();
    let body = dispatch_request(request, engine).await?;
    Ok((body, session))
}

async fn dispatch_with_sessions<E>(
    soap_body: &str,
    engine: &E,
    sessions: &SessionManager,
) -> Result<(String, Option<SessionHeader>)>
where
    E: XmlaEngine + ?Sized,
{
    let mut request = parse(soap_body)?;
    let response_session = establish_session(&mut request, sessions)?;
    let body = dispatch_request(request, engine).await?;
    Ok((body, response_session))
}

async fn dispatch_request<E>(request: XmlaRequest, engine: &E) -> Result<String>
where
    E: XmlaEngine + ?Sized,
{
    match request {
        XmlaRequest::Discover(request) => {
            let content = request.properties.content()?;
            if request.properties.discover_format()? != Format::Tabular {
                return Err(XmlaError::InvalidDiscoverFormat(
                    request
                        .properties
                        .get("Format")
                        .cloned()
                        .unwrap_or_default(),
                ));
            }
            let rowset = engine
                .discover(request)
                .await
                .map_err(|error| XmlaError::engine(EngineOperation::Discover, error))?;
            serialize_discover_response(&rowset, content)
        }
        XmlaRequest::Execute(request) => {
            let content = request.properties.content()?;
            request.properties.format()?;
            if let ExecuteCommand::Statement(statement) = &request.command {
                validate_drillthrough(statement)?;
            }
            let result = engine
                .execute(request)
                .await
                .map_err(|error| XmlaError::engine(EngineOperation::Execute, error))?;
            serialize_execute_response(&result, content)
        }
    }
}

fn validate_drillthrough(statement: &str) -> Result<()> {
    let uppercase = statement.to_uppercase();
    if !uppercase.contains("DRILLTHROUGH") {
        return Ok(());
    }
    if !uppercase.trim_start().starts_with("DRILLTHROUGH")
        && (uppercase.contains("MAXROWS") || uppercase.contains("FIRSTROWSET"))
    {
        return Err(XmlaError::InvalidDrillThrough(
            "DRILLTHROUGH options require a DRILLTHROUGH statement".into(),
        ));
    }
    let tokens = uppercase.split_whitespace().collect::<Vec<_>>();
    for (index, token) in tokens.iter().enumerate() {
        if matches!(*token, "MAXROWS" | "FIRSTROWSET") {
            let Some(value) = tokens.get(index + 1) else {
                return Err(XmlaError::InvalidDrillThrough(format!(
                    "{token} requires a non-negative integer"
                )));
            };
            if value.parse::<u64>().is_err() {
                return Err(XmlaError::InvalidDrillThrough(format!(
                    "{token} requires a non-negative integer"
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod test_xml;

#[cfg(test)]
mod tests;
