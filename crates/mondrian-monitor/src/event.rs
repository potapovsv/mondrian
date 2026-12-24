use crate::ClockTime;
use std::fmt::{Display, Formatter};
use std::time::{Duration, SystemTime};

macro_rules! id_type {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub u64);

        impl Display for $name {
            fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
                Display::fmt(&self.0, formatter)
            }
        }
    };
}

id_type!(ConnectionId);
id_type!(StatementId);
id_type!(ExecutionId);
id_type!(SqlStatementId);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Completion {
    Succeeded,
    Cancelled,
    TimedOut,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqlPurpose {
    CellSegment,
    Dimension,
    Metadata,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellCacheSource {
    Sql,
    Rollup,
    External,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheDelta {
    pub hits: u64,
    pub misses: u64,
    pub pending: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ConnectionEvent {
    pub time: ClockTime,
    pub connection_id: ConnectionId,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatementEvent {
    pub time: ClockTime,
    pub connection_id: ConnectionId,
    pub statement_id: StatementId,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExecutionEvent {
    pub time: ClockTime,
    pub connection_id: ConnectionId,
    pub statement_id: StatementId,
    pub execution_id: ExecutionId,
    pub parent_execution_id: Option<ExecutionId>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExecutionPhaseEvent {
    pub time: ClockTime,
    pub execution_id: ExecutionId,
    pub phase: u32,
    pub cache: CacheDelta,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExecutionEndEvent {
    pub time: ClockTime,
    pub execution_id: ExecutionId,
    pub completion: Completion,
    pub error_kind: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SqlStatementStartEvent {
    pub time: ClockTime,
    pub execution_id: ExecutionId,
    pub sql_statement_id: SqlStatementId,
    pub purpose: SqlPurpose,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SqlStatementExecuteEvent {
    pub time: ClockTime,
    pub sql_statement_id: SqlStatementId,
    pub duration: Duration,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SqlStatementEndEvent {
    pub time: ClockTime,
    pub sql_statement_id: SqlStatementId,
    pub rows: u64,
    pub completion: Completion,
    pub error_kind: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CellCacheEvent {
    pub time: ClockTime,
    pub execution_id: ExecutionId,
    pub coordinate_count: u64,
    pub cell_count: u64,
    pub source: CellCacheSource,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    ConnectionStart(ConnectionEvent),
    ConnectionEnd(ConnectionEvent),
    StatementStart(StatementEvent),
    StatementEnd(StatementEvent),
    ExecutionStart(ExecutionEvent),
    ExecutionPhase(ExecutionPhaseEvent),
    ExecutionEnd(ExecutionEndEvent),
    SqlStatementStart(SqlStatementStartEvent),
    SqlStatementExecute(SqlStatementExecuteEvent),
    SqlStatementEnd(SqlStatementEndEvent),
    CellCacheSegmentCreate(CellCacheEvent),
    CellCacheSegmentDelete(CellCacheEvent),
}

impl Event {
    pub fn time(&self) -> ClockTime {
        match self {
            Self::ConnectionStart(event) | Self::ConnectionEnd(event) => event.time,
            Self::StatementStart(event) | Self::StatementEnd(event) => event.time,
            Self::ExecutionStart(event) => event.time,
            Self::ExecutionPhase(event) => event.time,
            Self::ExecutionEnd(event) => event.time,
            Self::SqlStatementStart(event) => event.time,
            Self::SqlStatementExecute(event) => event.time,
            Self::SqlStatementEnd(event) => event.time,
            Self::CellCacheSegmentCreate(event) | Self::CellCacheSegmentDelete(event) => event.time,
        }
    }

    pub fn timestamp(&self) -> SystemTime {
        self.time().timestamp
    }

    pub fn accept(&self, visitor: &mut dyn EventVisitor) {
        match self {
            Self::ConnectionStart(event) => visitor.connection_start(event),
            Self::ConnectionEnd(event) => visitor.connection_end(event),
            Self::StatementStart(event) => visitor.statement_start(event),
            Self::StatementEnd(event) => visitor.statement_end(event),
            Self::ExecutionStart(event) => visitor.execution_start(event),
            Self::ExecutionPhase(event) => visitor.execution_phase(event),
            Self::ExecutionEnd(event) => visitor.execution_end(event),
            Self::SqlStatementStart(event) => visitor.sql_statement_start(event),
            Self::SqlStatementExecute(event) => visitor.sql_statement_execute(event),
            Self::SqlStatementEnd(event) => visitor.sql_statement_end(event),
            Self::CellCacheSegmentCreate(event) => visitor.cell_cache_segment_create(event),
            Self::CellCacheSegmentDelete(event) => visitor.cell_cache_segment_delete(event),
        }
    }
}

pub trait EventVisitor: Send {
    fn connection_start(&mut self, _event: &ConnectionEvent) {}
    fn connection_end(&mut self, _event: &ConnectionEvent) {}
    fn statement_start(&mut self, _event: &StatementEvent) {}
    fn statement_end(&mut self, _event: &StatementEvent) {}
    fn execution_start(&mut self, _event: &ExecutionEvent) {}
    fn execution_phase(&mut self, _event: &ExecutionPhaseEvent) {}
    fn execution_end(&mut self, _event: &ExecutionEndEvent) {}
    fn sql_statement_start(&mut self, _event: &SqlStatementStartEvent) {}
    fn sql_statement_execute(&mut self, _event: &SqlStatementExecuteEvent) {}
    fn sql_statement_end(&mut self, _event: &SqlStatementEndEvent) {}
    fn cell_cache_segment_create(&mut self, _event: &CellCacheEvent) {}
    fn cell_cache_segment_delete(&mut self, _event: &CellCacheEvent) {}
}
