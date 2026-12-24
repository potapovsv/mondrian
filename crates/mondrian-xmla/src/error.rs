use crate::constants::*;
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FaultCode {
    Client,
    Server,
    MustUnderstand,
    VersionMismatch,
}

impl fmt::Display for FaultCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Client => "Client",
            Self::Server => "Server",
            Self::MustUnderstand => "MustUnderstand",
            Self::VersionMismatch => "VersionMismatch",
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EngineOperation {
    Discover,
    Execute,
}

#[derive(Debug, thiserror::Error)]
pub enum XmlaError {
    #[error("malformed XML: {0}")]
    MalformedXml(String),
    #[error("DTD and external entities are not allowed in SOAP requests")]
    DtdForbidden,
    #[error("invalid SOAP Envelope: {0}")]
    InvalidEnvelope(String),
    #[error("invalid SOAP Header: {0}")]
    InvalidHeader(String),
    #[error("unrecognized mandatory SOAP Header: {0}")]
    UnknownMustUnderstandHeader(String),
    #[error("unknown XML/A session {0:?}")]
    UnknownSession(String),
    #[error("expired XML/A session {0:?}")]
    ExpiredSession(String),
    #[error("invalid SOAP Body: {0}")]
    InvalidBody(String),
    #[error("invalid Discover RequestType: {0}")]
    InvalidRequestType(String),
    #[error("invalid Discover Restrictions: {0}")]
    InvalidRestrictions(String),
    #[error("invalid Discover RestrictionList: {0}")]
    InvalidRestrictionList(String),
    #[error("invalid XML/A Properties: {0}")]
    InvalidProperties(String),
    #[error("invalid XML/A PropertyList: {0}")]
    InvalidPropertyList(String),
    #[error("invalid Execute Command: {0}")]
    InvalidCommand(String),
    #[error("invalid Execute Statement: {0}")]
    InvalidStatement(String),
    #[error("invalid property {name}={value:?}: {message}")]
    InvalidProperty {
        name: String,
        value: String,
        message: String,
    },
    #[error("Discover supports only Tabular format, got {0}")]
    InvalidDiscoverFormat(String),
    #[error("invalid DRILLTHROUGH format: {0}")]
    InvalidDrillThrough(String),
    #[error("rowset error: {0}")]
    InvalidRowset(String),
    #[error("value required for non-nullable column {0}")]
    MissingColumn(String),
    #[error("XML serialization error: {0}")]
    Serialization(String),
    #[error("{operation:?} engine error: {source}")]
    Engine {
        operation: EngineOperation,
        #[source]
        source: mondrian::Error,
    },
}

impl XmlaError {
    pub(crate) fn invalid_property(
        name: impl Into<String>,
        value: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self::InvalidProperty {
            name: name.into(),
            value: value.into(),
            message: message.into(),
        }
    }

    pub(crate) fn engine(operation: EngineOperation, source: mondrian::Error) -> Self {
        Self::Engine { operation, source }
    }

    pub fn fault_code(&self) -> FaultCode {
        match self {
            Self::UnknownMustUnderstandHeader(_) => FaultCode::MustUnderstand,
            Self::MalformedXml(_)
            | Self::UnknownSession(_)
            | Self::ExpiredSession(_)
            | Self::DtdForbidden
            | Self::InvalidEnvelope(_)
            | Self::InvalidBody(_)
            | Self::InvalidRequestType(_)
            | Self::InvalidRestrictions(_)
            | Self::InvalidRestrictionList(_)
            | Self::InvalidProperties(_)
            | Self::InvalidPropertyList(_)
            | Self::InvalidCommand(_)
            | Self::InvalidStatement(_)
            | Self::InvalidProperty { .. }
            | Self::InvalidDiscoverFormat(_)
            | Self::InvalidDrillThrough(_)
            | Self::InvalidRowset(_)
            | Self::MissingColumn(_) => FaultCode::Client,
            Self::InvalidHeader(_) | Self::Serialization(_) => FaultCode::Server,
            Self::Engine { source, .. } => match source {
                mondrian::Error::Parse { .. }
                | mondrian::Error::Validation(_)
                | mondrian::Error::Unsupported(_) => FaultCode::Client,
                _ => FaultCode::Server,
            },
        }
    }

    pub fn error_code(&self) -> &'static str {
        match self {
            Self::MalformedXml(_) | Self::DtdForbidden | Self::InvalidEnvelope(_) => {
                USM_DOM_PARSE_CODE
            }
            Self::UnknownMustUnderstandHeader(_) => HSH_MUST_UNDERSTAND_CODE,
            Self::UnknownSession(_) | Self::ExpiredSession(_) => HSH_BAD_SESSION_ID_CODE,
            Self::InvalidHeader(_) => HSH_UNKNOWN_CODE,
            Self::InvalidBody(_) => HSB_BAD_SOAP_BODY_CODE,
            Self::InvalidRequestType(_) => HSB_BAD_REQUEST_TYPE_CODE,
            Self::InvalidRestrictions(_) => HSB_BAD_RESTRICTIONS_CODE,
            Self::InvalidRestrictionList(_) => HSB_BAD_RESTRICTION_LIST_CODE,
            Self::InvalidProperties(_) | Self::InvalidProperty { .. } => HSB_BAD_PROPERTIES_CODE,
            Self::InvalidPropertyList(_) => HSB_BAD_PROPERTIES_LIST_CODE,
            Self::InvalidCommand(_) => HSB_BAD_COMMAND_CODE,
            Self::InvalidStatement(_) => HSB_BAD_STATEMENT_CODE,
            Self::InvalidDiscoverFormat(_) => HSB_DISCOVER_FORMAT_CODE,
            Self::InvalidDrillThrough(_) => HSB_DRILL_THROUGH_FORMAT_CODE,
            Self::InvalidRowset(_) => HSB_EXECUTE_UNPARSE_CODE,
            Self::MissingColumn(_) => HSB_BAD_NON_NULLABLE_COLUMN_CODE,
            Self::Serialization(_) => MSM_UNKNOWN_CODE,
            Self::Engine { operation, source } => match operation {
                EngineOperation::Discover => HSB_PROCESS_CODE,
                EngineOperation::Execute => match source {
                    mondrian::Error::Parse { .. } => HSB_PARSE_QUERY_CODE,
                    _ => HSB_EXECUTE_QUERY_CODE,
                },
            },
        }
    }

    pub fn fault_string(&self) -> &'static str {
        match self {
            Self::MalformedXml(_) | Self::DtdForbidden | Self::InvalidEnvelope(_) => {
                "DOM parse errors occur"
            }
            Self::UnknownMustUnderstandHeader(_) => {
                "SOAP Header must understand element not recognized"
            }
            Self::UnknownSession(_) | Self::ExpiredSession(_) => "Bad Session Id, re-start session",
            Self::InvalidHeader(_) => "Unknown error handle soap header",
            Self::InvalidBody(_) => "SOAP Body not correctly formed",
            Self::InvalidRequestType(_) => "XMLA SOAP bad Discover RequestType element",
            Self::InvalidRestrictions(_) => "XMLA SOAP bad Discover Restrictions element",
            Self::InvalidRestrictionList(_) => {
                "XMLA SOAP too many Discover RestrictionList element"
            }
            Self::InvalidProperties(_) | Self::InvalidProperty { .. } => {
                "XMLA SOAP bad Discover or Execute Properties element"
            }
            Self::InvalidPropertyList(_) => {
                "XMLA SOAP bad Discover or Execute PropertyList element"
            }
            Self::InvalidCommand(_) => "XMLA SOAP bad Execute Command element",
            Self::InvalidStatement(_) => "XMLA SOAP bad Execute Statement element",
            Self::InvalidDiscoverFormat(_) => "XMLA Discover format error",
            Self::InvalidDrillThrough(_) => "XMLA Drill Through format error",
            Self::InvalidRowset(_) | Self::Serialization(_) => {
                "XMLA response unparse results error"
            }
            Self::MissingColumn(_) => "XMLA SOAP non-nullable column",
            Self::Engine {
                operation: EngineOperation::Discover,
                ..
            } => "XMLA SOAP Body processing error",
            Self::Engine {
                operation: EngineOperation::Execute,
                source: mondrian::Error::Parse { .. },
            } => "XMLA MDX parse failed",
            Self::Engine {
                operation: EngineOperation::Execute,
                ..
            } => "XMLA MDX execute failed",
        }
    }

    pub fn qualified_fault_code(&self) -> String {
        format!("SOAP-ENV:{}.{}", self.fault_code(), self.error_code())
    }

    pub fn detail(&self) -> String {
        match self {
            Self::Engine { source, .. } => source.to_string(),
            _ => self.to_string(),
        }
    }
}
