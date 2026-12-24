use crate::*;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use thiserror::Error;

pub const DEFAULT_HISTORY_LIMIT: usize = 1024;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum MonitorError {
    #[error("connection {0} is not active")]
    UnknownConnection(ConnectionId),
    #[error("connection {0} is already active")]
    DuplicateConnection(ConnectionId),
    #[error("statement {0} is not active")]
    UnknownStatement(StatementId),
    #[error("statement {0} is already active")]
    DuplicateStatement(StatementId),
    #[error("execution {0} is not active")]
    UnknownExecution(ExecutionId),
    #[error("execution {0} is already active")]
    DuplicateExecution(ExecutionId),
    #[error("parent execution {0} is not active")]
    UnknownParentExecution(ExecutionId),
    #[error("SQL statement {0} is not active")]
    UnknownSqlStatement(SqlStatementId),
    #[error("SQL statement {0} is already active")]
    DuplicateSqlStatement(SqlStatementId),
    #[error("statement {statement_id} belongs to another connection")]
    StatementConnectionMismatch { statement_id: StatementId },
    #[error("execution phase {actual} is out of order; expected {expected}")]
    InvalidPhase { expected: u64, actual: u32 },
    #[error("statement {0} still has running executions")]
    StatementHasRunningExecutions(StatementId),
    #[error("connection {0} still has open statements")]
    ConnectionHasOpenStatements(ConnectionId),
    #[error("event time is earlier than the paired start")]
    ClockRegression,
}

#[derive(Clone)]
pub struct Monitor {
    inner: Arc<MonitorInner>,
}

struct MonitorInner {
    clock: Arc<dyn Clock>,
    history_limit: usize,
    state: Mutex<State>,
    visitors: Mutex<Vec<Box<dyn EventVisitor>>>,
    next_connection: AtomicU64,
    next_statement: AtomicU64,
    next_execution: AtomicU64,
    next_sql: AtomicU64,
}

struct ActiveConnection {
    start: ClockTime,
}

struct ActiveStatement {
    connection_id: ConnectionId,
    start: ClockTime,
    execution_count: u64,
}

struct ActiveExecution {
    connection_id: ConnectionId,
    statement_id: StatementId,
    parent_execution_id: Option<ExecutionId>,
    start: ClockTime,
    counters: ExecutionCounters,
    scopes: BTreeMap<&'static str, ScopeInfo>,
}

struct ActiveSqlStatement {
    execution_id: ExecutionId,
    purpose: SqlPurpose,
    start: ClockTime,
    execute_duration: Duration,
}

#[derive(Default)]
struct State {
    connections: BTreeMap<ConnectionId, ActiveConnection>,
    statements: BTreeMap<StatementId, ActiveStatement>,
    executions: BTreeMap<ExecutionId, ActiveExecution>,
    sql_statements: BTreeMap<SqlStatementId, ActiveSqlStatement>,
    counters: MonitorCounters,
    history: HistoricalBuffers,
    event_sequence: u64,
}

#[derive(Default)]
struct HistoricalBuffers {
    connections: VecDeque<ConnectionInfo>,
    statements: VecDeque<StatementInfo>,
    executions: VecDeque<ExecutionInfo>,
    sql_statements: VecDeque<SqlStatementInfo>,
    events: VecDeque<HistoricalEvent>,
}

impl Monitor {
    pub fn new(history_limit: usize) -> Self {
        Self::with_clock(history_limit, Arc::new(SystemClock::new()))
    }

    pub fn with_clock(history_limit: usize, clock: Arc<dyn Clock>) -> Self {
        Self {
            inner: Arc::new(MonitorInner {
                clock,
                history_limit,
                state: Mutex::new(State::default()),
                visitors: Mutex::new(Vec::new()),
                next_connection: AtomicU64::new(1),
                next_statement: AtomicU64::new(1),
                next_execution: AtomicU64::new(1),
                next_sql: AtomicU64::new(1),
            }),
        }
    }

    pub fn add_visitor<V>(&self, visitor: V)
    where
        V: EventVisitor + 'static,
    {
        lock(&self.inner.visitors).push(Box::new(visitor));
    }

    pub fn record(&self, event: Event) -> Result<(), MonitorError> {
        let mut state = lock(&self.inner.state);
        if let Err(error) = apply_event(&mut state, &event, self.inner.history_limit) {
            state.counters.rejected_event_count += 1;
            return Err(error);
        }
        state.event_sequence += 1;
        let sequence = state.event_sequence;
        push_bounded(
            &mut state.history.events,
            HistoricalEvent {
                sequence,
                event: event.clone(),
            },
            self.inner.history_limit,
        );
        drop(state);
        for visitor in lock(&self.inner.visitors).iter_mut() {
            event.accept(visitor.as_mut());
        }
        Ok(())
    }

    pub fn start_connection(&self) -> ConnectionId {
        let connection_id = ConnectionId(next(&self.inner.next_connection));
        let event = Event::ConnectionStart(ConnectionEvent {
            time: self.now(),
            connection_id,
        });
        self.record(event)
            .expect("generated connection ID must be unique");
        connection_id
    }

    pub fn end_connection(&self, connection_id: ConnectionId) -> Result<(), MonitorError> {
        self.record(Event::ConnectionEnd(ConnectionEvent {
            time: self.now(),
            connection_id,
        }))
    }

    pub fn start_statement(
        &self,
        connection_id: ConnectionId,
    ) -> Result<StatementId, MonitorError> {
        let statement_id = StatementId(next(&self.inner.next_statement));
        self.record(Event::StatementStart(StatementEvent {
            time: self.now(),
            connection_id,
            statement_id,
        }))?;
        Ok(statement_id)
    }

    pub fn end_statement(&self, statement_id: StatementId) -> Result<(), MonitorError> {
        let connection_id = lock(&self.inner.state)
            .statements
            .get(&statement_id)
            .map(|statement| statement.connection_id)
            .ok_or(MonitorError::UnknownStatement(statement_id))?;
        self.record(Event::StatementEnd(StatementEvent {
            time: self.now(),
            connection_id,
            statement_id,
        }))
    }

    pub fn start_execution(
        &self,
        statement_id: StatementId,
        parent_execution_id: Option<ExecutionId>,
    ) -> Result<ExecutionId, MonitorError> {
        let connection_id = lock(&self.inner.state)
            .statements
            .get(&statement_id)
            .map(|statement| statement.connection_id)
            .ok_or(MonitorError::UnknownStatement(statement_id))?;
        let execution_id = ExecutionId(next(&self.inner.next_execution));
        self.record(Event::ExecutionStart(ExecutionEvent {
            time: self.now(),
            connection_id,
            statement_id,
            execution_id,
            parent_execution_id,
        }))?;
        Ok(execution_id)
    }

    pub fn execution_phase(
        &self,
        execution_id: ExecutionId,
        phase: u32,
        cache: CacheDelta,
    ) -> Result<(), MonitorError> {
        self.record(Event::ExecutionPhase(ExecutionPhaseEvent {
            time: self.now(),
            execution_id,
            phase,
            cache,
        }))
    }

    pub fn end_execution(
        &self,
        execution_id: ExecutionId,
        completion: Completion,
    ) -> Result<(), MonitorError> {
        self.end_execution_with_error(execution_id, completion, None)
    }

    pub fn cancel_execution(&self, execution_id: ExecutionId) -> Result<(), MonitorError> {
        self.end_execution(execution_id, Completion::Cancelled)
    }

    pub fn timeout_execution(&self, execution_id: ExecutionId) -> Result<(), MonitorError> {
        self.end_execution(execution_id, Completion::TimedOut)
    }

    pub fn fail_execution(
        &self,
        execution_id: ExecutionId,
        error_kind: &'static str,
    ) -> Result<(), MonitorError> {
        self.end_execution_with_error(execution_id, Completion::Failed, Some(error_kind.into()))
    }

    fn end_execution_with_error(
        &self,
        execution_id: ExecutionId,
        completion: Completion,
        error_kind: Option<String>,
    ) -> Result<(), MonitorError> {
        self.record(Event::ExecutionEnd(ExecutionEndEvent {
            time: self.now(),
            execution_id,
            completion,
            error_kind,
        }))
    }

    pub fn start_sql_statement(
        &self,
        execution_id: ExecutionId,
        purpose: SqlPurpose,
    ) -> Result<SqlStatementId, MonitorError> {
        let sql_statement_id = SqlStatementId(next(&self.inner.next_sql));
        self.record(Event::SqlStatementStart(SqlStatementStartEvent {
            time: self.now(),
            execution_id,
            sql_statement_id,
            purpose,
        }))?;
        Ok(sql_statement_id)
    }

    pub fn sql_statement_executed(
        &self,
        sql_statement_id: SqlStatementId,
        duration: Duration,
    ) -> Result<(), MonitorError> {
        self.record(Event::SqlStatementExecute(SqlStatementExecuteEvent {
            time: self.now(),
            sql_statement_id,
            duration,
        }))
    }

    pub fn end_sql_statement(
        &self,
        sql_statement_id: SqlStatementId,
        rows: u64,
        completion: Completion,
    ) -> Result<(), MonitorError> {
        self.record(Event::SqlStatementEnd(SqlStatementEndEvent {
            time: self.now(),
            sql_statement_id,
            rows,
            completion,
            error_kind: None,
        }))
    }

    pub fn cell_cache_segment_create(
        &self,
        execution_id: ExecutionId,
        coordinate_count: u64,
        cell_count: u64,
        source: CellCacheSource,
    ) -> Result<(), MonitorError> {
        self.record(Event::CellCacheSegmentCreate(CellCacheEvent {
            time: self.now(),
            execution_id,
            coordinate_count,
            cell_count,
            source,
        }))
    }

    pub fn cell_cache_segment_delete(
        &self,
        execution_id: ExecutionId,
        coordinate_count: u64,
        cell_count: u64,
        source: CellCacheSource,
    ) -> Result<(), MonitorError> {
        self.record(Event::CellCacheSegmentDelete(CellCacheEvent {
            time: self.now(),
            execution_id,
            coordinate_count,
            cell_count,
            source,
        }))
    }

    pub fn snapshot(&self) -> MonitorSnapshot {
        let now = self.now();
        let state = lock(&self.inner.state);
        let current = CurrentInfo {
            connections: state
                .connections
                .iter()
                .map(|(id, connection)| ConnectionInfo {
                    connection_id: *id,
                    timing: active_timing(connection.start, now),
                })
                .collect(),
            statements: state
                .statements
                .iter()
                .map(|(id, statement)| StatementInfo {
                    connection_id: statement.connection_id,
                    statement_id: *id,
                    timing: active_timing(statement.start, now),
                    execution_count: statement.execution_count,
                })
                .collect(),
            executions: state
                .executions
                .iter()
                .map(|(id, execution)| ExecutionInfo {
                    connection_id: execution.connection_id,
                    statement_id: execution.statement_id,
                    execution_id: *id,
                    parent_execution_id: execution.parent_execution_id,
                    timing: active_timing(execution.start, now),
                    completion: None,
                    error_kind: None,
                    counters: execution.counters.clone(),
                    scopes: execution.scopes.clone(),
                })
                .collect(),
            sql_statements: state
                .sql_statements
                .iter()
                .map(|(id, sql)| SqlStatementInfo {
                    execution_id: sql.execution_id,
                    sql_statement_id: *id,
                    purpose: sql.purpose,
                    timing: active_timing(sql.start, now),
                    execute_duration: sql.execute_duration,
                    rows: 0,
                    completion: None,
                    error_kind: None,
                })
                .collect(),
        };
        MonitorSnapshot {
            captured_at: now.timestamp,
            counters: state.counters.clone(),
            current,
            history: HistoricalInfo {
                connections: state.history.connections.iter().cloned().collect(),
                statements: state.history.statements.iter().cloned().collect(),
                executions: state.history.executions.iter().cloned().collect(),
                sql_statements: state.history.sql_statements.iter().cloned().collect(),
                events: state.history.events.iter().cloned().collect(),
            },
        }
    }

    pub(crate) fn now(&self) -> ClockTime {
        self.inner.clock.now()
    }

    pub fn record_scope(
        &self,
        execution_id: ExecutionId,
        name: &'static str,
        duration: Duration,
    ) -> Result<(), MonitorError> {
        let mut state = lock(&self.inner.state);
        let execution = state
            .executions
            .get_mut(&execution_id)
            .ok_or(MonitorError::UnknownExecution(execution_id))?;
        let scope = execution.scopes.entry(name).or_default();
        scope.count += 1;
        scope.total_duration += duration;
        Ok(())
    }
}

impl Default for Monitor {
    fn default() -> Self {
        Self::new(DEFAULT_HISTORY_LIMIT)
    }
}

fn apply_event(state: &mut State, event: &Event, history_limit: usize) -> Result<(), MonitorError> {
    match event {
        Event::ConnectionStart(event) => {
            if state.connections.contains_key(&event.connection_id) {
                return Err(MonitorError::DuplicateConnection(event.connection_id));
            }
            state
                .connections
                .insert(event.connection_id, ActiveConnection { start: event.time });
            state.counters.connection_start_count += 1;
        }
        Event::ConnectionEnd(event) => {
            if state
                .statements
                .values()
                .any(|statement| statement.connection_id == event.connection_id)
            {
                return Err(MonitorError::ConnectionHasOpenStatements(
                    event.connection_id,
                ));
            }
            let connection = state
                .connections
                .remove(&event.connection_id)
                .ok_or(MonitorError::UnknownConnection(event.connection_id))?;
            state.counters.connection_end_count += 1;
            push_bounded(
                &mut state.history.connections,
                ConnectionInfo {
                    connection_id: event.connection_id,
                    timing: ended_timing(connection.start, event.time)?,
                },
                history_limit,
            );
        }
        Event::StatementStart(event) => {
            if !state.connections.contains_key(&event.connection_id) {
                return Err(MonitorError::UnknownConnection(event.connection_id));
            }
            if state.statements.contains_key(&event.statement_id) {
                return Err(MonitorError::DuplicateStatement(event.statement_id));
            }
            state.statements.insert(
                event.statement_id,
                ActiveStatement {
                    connection_id: event.connection_id,
                    start: event.time,
                    execution_count: 0,
                },
            );
            state.counters.statement_start_count += 1;
        }
        Event::StatementEnd(event) => {
            let statement = state
                .statements
                .get(&event.statement_id)
                .ok_or(MonitorError::UnknownStatement(event.statement_id))?;
            if statement.connection_id != event.connection_id {
                return Err(MonitorError::StatementConnectionMismatch {
                    statement_id: event.statement_id,
                });
            }
            if state
                .executions
                .values()
                .any(|execution| execution.statement_id == event.statement_id)
            {
                return Err(MonitorError::StatementHasRunningExecutions(
                    event.statement_id,
                ));
            }
            let statement = state
                .statements
                .remove(&event.statement_id)
                .expect("checked active");
            state.counters.statement_end_count += 1;
            push_bounded(
                &mut state.history.statements,
                StatementInfo {
                    connection_id: statement.connection_id,
                    statement_id: event.statement_id,
                    timing: ended_timing(statement.start, event.time)?,
                    execution_count: statement.execution_count,
                },
                history_limit,
            );
        }
        Event::ExecutionStart(event) => {
            let statement = state
                .statements
                .get_mut(&event.statement_id)
                .ok_or(MonitorError::UnknownStatement(event.statement_id))?;
            if statement.connection_id != event.connection_id {
                return Err(MonitorError::StatementConnectionMismatch {
                    statement_id: event.statement_id,
                });
            }
            if state.executions.contains_key(&event.execution_id) {
                return Err(MonitorError::DuplicateExecution(event.execution_id));
            }
            if let Some(parent) = event.parent_execution_id {
                if !state.executions.contains_key(&parent) {
                    return Err(MonitorError::UnknownParentExecution(parent));
                }
            }
            statement.execution_count += 1;
            state.executions.insert(
                event.execution_id,
                ActiveExecution {
                    connection_id: event.connection_id,
                    statement_id: event.statement_id,
                    parent_execution_id: event.parent_execution_id,
                    start: event.time,
                    counters: ExecutionCounters::default(),
                    scopes: BTreeMap::new(),
                },
            );
            state.counters.execution_start_count += 1;
        }
        Event::ExecutionPhase(event) => {
            let execution = state
                .executions
                .get_mut(&event.execution_id)
                .ok_or(MonitorError::UnknownExecution(event.execution_id))?;
            if u64::from(event.phase) != execution.counters.phase_count {
                return Err(MonitorError::InvalidPhase {
                    expected: execution.counters.phase_count,
                    actual: event.phase,
                });
            }
            execution.counters.phase_count += 1;
            execution.counters.cache_hits += event.cache.hits;
            execution.counters.cache_misses += event.cache.misses;
            execution.counters.cache_pending += event.cache.pending;
            state.counters.cache_hits += event.cache.hits;
            state.counters.cache_misses += event.cache.misses;
            state.counters.cache_pending += event.cache.pending;
        }
        Event::ExecutionEnd(event) => {
            let execution = state
                .executions
                .get(&event.execution_id)
                .ok_or(MonitorError::UnknownExecution(event.execution_id))?;
            ended_timing(execution.start, event.time)?;
            let execution = state
                .executions
                .remove(&event.execution_id)
                .expect("checked active");
            let sql_ids = state
                .sql_statements
                .iter()
                .filter(|(_, sql)| sql.execution_id == event.execution_id)
                .map(|(id, _)| *id)
                .collect::<Vec<_>>();
            for sql_id in sql_ids {
                close_sql(
                    state,
                    sql_id,
                    event.time,
                    0,
                    event.completion,
                    event.error_kind.clone(),
                    history_limit,
                )?;
            }
            state.counters.execution_end_count += 1;
            push_bounded(
                &mut state.history.executions,
                ExecutionInfo {
                    connection_id: execution.connection_id,
                    statement_id: execution.statement_id,
                    execution_id: event.execution_id,
                    parent_execution_id: execution.parent_execution_id,
                    timing: ended_timing(execution.start, event.time)?,
                    completion: Some(event.completion),
                    error_kind: event.error_kind.clone(),
                    counters: execution.counters,
                    scopes: execution.scopes,
                },
                history_limit,
            );
        }
        Event::SqlStatementStart(event) => {
            if !state.executions.contains_key(&event.execution_id) {
                return Err(MonitorError::UnknownExecution(event.execution_id));
            }
            if state.sql_statements.contains_key(&event.sql_statement_id) {
                return Err(MonitorError::DuplicateSqlStatement(event.sql_statement_id));
            }
            state.sql_statements.insert(
                event.sql_statement_id,
                ActiveSqlStatement {
                    execution_id: event.execution_id,
                    purpose: event.purpose,
                    start: event.time,
                    execute_duration: Duration::ZERO,
                },
            );
            state
                .executions
                .get_mut(&event.execution_id)
                .expect("checked active")
                .counters
                .sql_statement_start_count += 1;
            state.counters.sql_statement_start_count += 1;
        }
        Event::SqlStatementExecute(event) => {
            let sql = state
                .sql_statements
                .get_mut(&event.sql_statement_id)
                .ok_or(MonitorError::UnknownSqlStatement(event.sql_statement_id))?;
            ended_timing(sql.start, event.time)?;
            sql.execute_duration += event.duration;
            let execution = state
                .executions
                .get_mut(&sql.execution_id)
                .expect("SQL parent is active");
            execution.counters.sql_statement_execute_count += 1;
            execution.counters.sql_execute_duration += event.duration;
            state.counters.sql_statement_execute_count += 1;
            state.counters.sql_execute_duration += event.duration;
        }
        Event::SqlStatementEnd(event) => {
            close_sql(
                state,
                event.sql_statement_id,
                event.time,
                event.rows,
                event.completion,
                event.error_kind.clone(),
                history_limit,
            )?;
        }
        Event::CellCacheSegmentCreate(event) => {
            let execution = state
                .executions
                .get_mut(&event.execution_id)
                .ok_or(MonitorError::UnknownExecution(event.execution_id))?;
            execution.counters.cell_cache_segments_created += 1;
            execution.counters.cell_cache_cells_created += event.cell_count;
            state.counters.cell_cache_segments_created += 1;
        }
        Event::CellCacheSegmentDelete(event) => {
            let execution = state
                .executions
                .get_mut(&event.execution_id)
                .ok_or(MonitorError::UnknownExecution(event.execution_id))?;
            execution.counters.cell_cache_segments_deleted += 1;
            execution.counters.cell_cache_cells_deleted += event.cell_count;
            state.counters.cell_cache_segments_deleted += 1;
        }
    }
    Ok(())
}

fn close_sql(
    state: &mut State,
    sql_statement_id: SqlStatementId,
    time: ClockTime,
    rows: u64,
    completion: Completion,
    error_kind: Option<String>,
    history_limit: usize,
) -> Result<(), MonitorError> {
    let sql = state
        .sql_statements
        .remove(&sql_statement_id)
        .ok_or(MonitorError::UnknownSqlStatement(sql_statement_id))?;
    let timing = ended_timing(sql.start, time)?;
    if let Some(execution) = state.executions.get_mut(&sql.execution_id) {
        execution.counters.sql_statement_end_count += 1;
        execution.counters.sql_row_fetch_count += rows;
    }
    state.counters.sql_statement_end_count += 1;
    state.counters.sql_row_fetch_count += rows;
    push_bounded(
        &mut state.history.sql_statements,
        SqlStatementInfo {
            execution_id: sql.execution_id,
            sql_statement_id,
            purpose: sql.purpose,
            timing,
            execute_duration: sql.execute_duration,
            rows,
            completion: Some(completion),
            error_kind,
        },
        history_limit,
    );
    Ok(())
}

fn active_timing(start: ClockTime, now: ClockTime) -> Timing {
    Timing {
        started_at: start.timestamp,
        ended_at: None,
        duration: now.monotonic.saturating_sub(start.monotonic),
    }
}

fn ended_timing(start: ClockTime, end: ClockTime) -> Result<Timing, MonitorError> {
    if end.monotonic < start.monotonic {
        return Err(MonitorError::ClockRegression);
    }
    Ok(Timing {
        started_at: start.timestamp,
        ended_at: Some(end.timestamp),
        duration: end.monotonic - start.monotonic,
    })
}

fn push_bounded<T>(history: &mut VecDeque<T>, value: T, limit: usize) {
    if limit == 0 {
        return;
    }
    if history.len() == limit {
        history.pop_front();
    }
    history.push_back(value);
}

fn next(sequence: &AtomicU64) -> u64 {
    sequence.fetch_add(1, Ordering::Relaxed)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_lifecycle_updates_snapshot_and_rejects_a_second_end() {
        let clock = Arc::new(ManualClock::default());
        let monitor = Monitor::with_clock(DEFAULT_HISTORY_LIMIT, clock.clone());

        let connection = monitor.start_connection();
        clock.advance(Duration::from_secs(5));
        assert_eq!(monitor.snapshot().current.connections.len(), 1);

        monitor.end_connection(connection).unwrap();
        assert_eq!(
            monitor.end_connection(connection),
            Err(MonitorError::UnknownConnection(connection))
        );

        let snapshot = monitor.snapshot();
        assert!(snapshot.current.connections.is_empty());
        assert_eq!(snapshot.history.connections.len(), 1);
        assert_eq!(snapshot.counters.connection_start_count, 1);
        assert_eq!(snapshot.counters.connection_end_count, 1);
        assert_eq!(snapshot.counters.rejected_event_count, 1);
        let sequences = snapshot.history.events.iter().map(|event| event.sequence);
        assert_eq!(sequences.collect::<Vec<_>>(), [1, 2]);
    }
}
