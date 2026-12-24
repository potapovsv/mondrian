use crate::{
    Completion, ConnectionId, Event, ExecutionId, SqlPurpose, SqlStatementId,
    StatementId,
};
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timing {
    pub started_at: SystemTime,
    pub ended_at: Option<SystemTime>,
    pub duration: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionInfo {
    pub connection_id: ConnectionId,
    pub timing: Timing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatementInfo {
    pub connection_id: ConnectionId,
    pub statement_id: StatementId,
    pub timing: Timing,
    pub execution_count: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecutionCounters {
    pub phase_count: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub cache_pending: u64,
    pub sql_statement_start_count: u64,
    pub sql_statement_execute_count: u64,
    pub sql_statement_end_count: u64,
    pub sql_row_fetch_count: u64,
    pub sql_execute_duration: Duration,
    pub cell_cache_segments_created: u64,
    pub cell_cache_segments_deleted: u64,
    pub cell_cache_cells_created: u64,
    pub cell_cache_cells_deleted: u64,
    pub cell_request_count: u64,
    pub expression_cache_hits: u64,
    pub expression_cache_misses: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScopeInfo {
    pub count: u64,
    pub total_duration: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionInfo {
    pub connection_id: ConnectionId,
    pub statement_id: StatementId,
    pub execution_id: ExecutionId,
    pub parent_execution_id: Option<ExecutionId>,
    pub timing: Timing,
    pub completion: Option<Completion>,
    pub error_kind: Option<String>,
    pub counters: ExecutionCounters,
    pub scopes: BTreeMap<&'static str, ScopeInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqlStatementInfo {
    pub execution_id: ExecutionId,
    pub sql_statement_id: SqlStatementId,
    pub purpose: SqlPurpose,
    pub timing: Timing,
    pub execute_duration: Duration,
    pub rows: u64,
    pub completion: Option<Completion>,
    pub error_kind: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MonitorCounters {
    pub connection_start_count: u64,
    pub connection_end_count: u64,
    pub statement_start_count: u64,
    pub statement_end_count: u64,
    pub execution_start_count: u64,
    pub execution_end_count: u64,
    pub sql_statement_start_count: u64,
    pub sql_statement_execute_count: u64,
    pub sql_statement_end_count: u64,
    pub sql_row_fetch_count: u64,
    pub sql_execute_duration: Duration,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub cache_pending: u64,
    pub cell_cache_segments_created: u64,
    pub cell_cache_segments_deleted: u64,
    pub rejected_event_count: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CurrentInfo {
    pub connections: Vec<ConnectionInfo>,
    pub statements: Vec<StatementInfo>,
    pub executions: Vec<ExecutionInfo>,
    pub sql_statements: Vec<SqlStatementInfo>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HistoricalInfo {
    pub connections: Vec<ConnectionInfo>,
    pub statements: Vec<StatementInfo>,
    pub executions: Vec<ExecutionInfo>,
    pub sql_statements: Vec<SqlStatementInfo>,
    pub events: Vec<HistoricalEvent>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HistoricalEvent {
    pub sequence: u64,
    pub event: Event,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MonitorSnapshot {
    pub captured_at: SystemTime,
    pub counters: MonitorCounters,
    pub current: CurrentInfo,
    pub history: HistoricalInfo,
}
