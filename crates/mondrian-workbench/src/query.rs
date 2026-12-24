use crate::credentials::redact_credentials;
use mondrian::{ConnectionConfig, Error, Position, QueryResult};
use mondrian_rolap::Connection;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QueryStatus {
    #[default]
    Idle,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

pub struct QueryRequest {
    pub id: u64,
    pub cancellation: CancellationToken,
}

#[derive(Default)]
pub struct QueryController {
    generation: u64,
    status: QueryStatus,
    result: Option<QueryResult>,
    table: Option<QueryTable>,
    error: Option<String>,
    cancellation: Option<CancellationToken>,
}

impl QueryController {
    pub fn start(&mut self) -> QueryRequest {
        if let Some(cancellation) = self.cancellation.take() {
            cancellation.cancel();
        }
        self.generation = self.generation.wrapping_add(1);
        self.status = QueryStatus::Running;
        self.result = None;
        self.table = None;
        self.error = None;
        let cancellation = CancellationToken::new();
        self.cancellation = Some(cancellation.clone());
        QueryRequest {
            id: self.generation,
            cancellation,
        }
    }

    pub fn complete(&mut self, id: u64, outcome: Result<QueryResult, String>) -> bool {
        if id != self.generation || self.status != QueryStatus::Running {
            return false;
        }
        self.cancellation = None;
        match outcome {
            Ok(result) => match QueryTable::from_result(&result) {
                Ok(table) => {
                    self.table = Some(table);
                    self.result = Some(result);
                    self.status = QueryStatus::Succeeded;
                }
                Err(error) => {
                    self.error = Some(error);
                    self.status = QueryStatus::Failed;
                }
            },
            Err(error) => {
                self.error = Some(error);
                self.status = QueryStatus::Failed;
            }
        }
        true
    }

    pub fn cancel(&mut self) {
        if let Some(cancellation) = self.cancellation.take() {
            cancellation.cancel();
        }
        if self.status == QueryStatus::Running {
            self.status = QueryStatus::Cancelled;
        }
    }

    pub fn status(&self) -> QueryStatus {
        self.status
    }

    pub fn result(&self) -> Option<&QueryResult> {
        self.result.as_ref()
    }

    pub fn table(&self) -> Option<&QueryTable> {
        self.table.as_ref()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn is_running(&self) -> bool {
        self.status == QueryStatus::Running
    }
}

impl Drop for QueryController {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueryTable {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl QueryTable {
    pub fn from_result(result: &QueryResult) -> Result<Self, String> {
        match result.axes.len() {
            0 => {
                let value = result
                    .cell(&[])
                    .map_err(|error| error.to_string())?
                    .formatted_value
                    .clone();
                Ok(Self {
                    columns: vec!["Value".into()],
                    rows: vec![vec![value]],
                })
            }
            1 => {
                let axis = &result.axes[0];
                let mut rows = Vec::with_capacity(axis.positions.len());
                for (index, position) in axis.positions.iter().enumerate() {
                    let value = result
                        .cell(&[index])
                        .map_err(|error| error.to_string())?
                        .formatted_value
                        .clone();
                    rows.push(vec![position_caption(position), value]);
                }
                Ok(Self {
                    columns: vec![axis.ordinal.name(), "Value".into()],
                    rows,
                })
            }
            2 => {
                let columns = &result.axes[0];
                let rows = &result.axes[1];
                let mut table = Self {
                    columns: Vec::with_capacity(columns.positions.len() + 1),
                    rows: Vec::with_capacity(rows.positions.len()),
                };
                table.columns.push(format!(
                    "{} / {}",
                    rows.ordinal.name(),
                    columns.ordinal.name()
                ));
                table
                    .columns
                    .extend(columns.positions.iter().map(position_caption));
                for (row_index, position) in rows.positions.iter().enumerate() {
                    let mut row = Vec::with_capacity(columns.positions.len() + 1);
                    row.push(position_caption(position));
                    for column_index in 0..columns.positions.len() {
                        let value = result
                            .cell(&[column_index, row_index])
                            .map_err(|error| error.to_string())?
                            .formatted_value
                            .clone();
                        row.push(value);
                    }
                    table.rows.push(row);
                }
                Ok(table)
            }
            axes => Err(format!(
                "the Workbench result table supports 0, 1 or 2 axes; got {axes}"
            )),
        }
    }
}

pub fn position_caption(position: &Position) -> String {
    let caption = position
        .members
        .iter()
        .map(|member| member.caption.as_str())
        .collect::<Vec<_>>()
        .join(" / ");
    if caption.is_empty() {
        "(empty)".into()
    } else {
        caption
    }
}

pub fn slicer_caption(result: &QueryResult) -> Option<String> {
    result.slicer.as_ref().map(|axis| {
        axis.positions
            .iter()
            .map(position_caption)
            .collect::<Vec<_>>()
            .join(" | ")
    })
}

pub async fn execute_mdx(
    config: ConnectionConfig,
    mdx: String,
    cancellation: CancellationToken,
) -> Result<QueryResult, String> {
    let database_url = config.database_url.clone();
    run_mdx(config, mdx, cancellation)
        .await
        .map_err(|error| redact_credentials(&error.to_string(), &database_url))
}

async fn run_mdx(
    config: ConnectionConfig,
    mdx: String,
    cancellation: CancellationToken,
) -> mondrian::Result<QueryResult> {
    let connection = tokio::select! {
        () = cancellation.cancelled() => return Err(Error::Canceled),
        connection = Connection::connect(config) => connection?,
    };
    let statement = connection.statement();
    let statement_cancellation = statement.cancellation_token();
    tokio::select! {
        () = cancellation.cancelled() => {
            statement_cancellation.cancel();
            Err(Error::Canceled)
        }
        result = statement.execute(&mdx) => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mondrian::{Axis, AxisOrdinal, Cell, Member, ScalarValue};
    use std::collections::BTreeMap;

    fn member(caption: &str) -> Member {
        Member {
            unique_name: format!("[{caption}]"),
            caption: caption.into(),
            dimension: "Test".into(),
            hierarchy: "Test".into(),
            level: "Level".into(),
        }
    }

    fn position(captions: &[&str]) -> Position {
        Position {
            members: captions.iter().map(|caption| member(caption)).collect(),
        }
    }

    fn axis(ordinal: AxisOrdinal, positions: Vec<Position>) -> Axis {
        Axis { ordinal, positions }
    }

    fn cell(ordinal: usize, formatted_value: &str) -> Cell {
        Cell {
            ordinal,
            value: ScalarValue::Integer(ordinal as i64),
            formatted_value: formatted_value.into(),
            properties: BTreeMap::new(),
        }
    }

    fn scalar_result(value: &str) -> QueryResult {
        QueryResult {
            axes: Vec::new(),
            slicer: None,
            cells: vec![cell(0, value)],
        }
    }

    #[test]
    fn new_query_cancels_previous_and_ignores_its_late_completion() {
        let mut controller = QueryController::default();
        let first = controller.start();
        let second = controller.start();
        assert!(first.cancellation.is_cancelled());
        assert!(controller.is_running());

        assert!(!controller.complete(first.id, Ok(scalar_result("stale"))));
        assert!(controller.is_running());
        assert!(controller.result().is_none());

        assert!(controller.complete(second.id, Ok(scalar_result("current"))));
        assert_eq!(controller.status(), QueryStatus::Succeeded);
        assert_eq!(
            controller.result().unwrap().cells[0].formatted_value,
            "current"
        );
    }

    #[test]
    fn cancel_and_failure_are_explicit_result_states() {
        let mut controller = QueryController::default();
        let request = controller.start();
        controller.cancel();
        assert!(request.cancellation.is_cancelled());
        assert_eq!(controller.status(), QueryStatus::Cancelled);
        assert!(!controller.complete(request.id, Err("late error".into())));
        assert!(controller.error().is_none());

        let request = controller.start();
        assert!(controller.complete(request.id, Err("invalid MDX".into())));
        assert_eq!(controller.status(), QueryStatus::Failed);
        assert_eq!(controller.error(), Some("invalid MDX"));
    }

    #[test]
    fn dropping_controller_cancels_background_work() {
        let cancellation = {
            let mut controller = QueryController::default();
            let request = controller.start();
            request.cancellation.clone()
        };
        assert!(cancellation.is_cancelled());
    }

    #[test]
    fn formats_zero_axis_result_with_formatted_value() {
        let table = QueryTable::from_result(&scalar_result("1,234.50 units")).unwrap();
        assert_eq!(table.columns, ["Value"]);
        assert_eq!(table.rows, [vec!["1,234.50 units"]]);
    }

    #[test]
    fn formats_one_axis_result_with_tuple_captions() {
        let result = QueryResult {
            axes: vec![axis(
                AxisOrdinal::Columns,
                vec![position(&["A", "All"]), position(&["B"])],
            )],
            slicer: None,
            cells: vec![cell(0, "42 units"), cell(1, "43 units")],
        };
        let table = QueryTable::from_result(&result).unwrap();
        assert_eq!(table.columns, ["COLUMNS", "Value"]);
        assert_eq!(
            table.rows,
            [vec!["A / All", "42 units"], vec!["B", "43 units"],]
        );
    }

    #[test]
    fn formats_two_axes_with_captions_and_formatted_values() {
        let result = QueryResult {
            axes: vec![
                axis(
                    AxisOrdinal::Columns,
                    vec![position(&["Sales"]), position(&["Cost"])],
                ),
                axis(
                    AxisOrdinal::Rows,
                    vec![position(&["1997"]), position(&["1998"])],
                ),
            ],
            slicer: Some(axis(AxisOrdinal::Slicer, vec![position(&["USA"])])),
            cells: vec![
                cell(0, "$10.00"),
                cell(1, "$1.00"),
                cell(2, "$20.00"),
                cell(3, "$2.00"),
            ],
        };
        let table = QueryTable::from_result(&result).unwrap();
        assert_eq!(table.columns, ["ROWS / COLUMNS", "Sales", "Cost"]);
        assert_eq!(
            table.rows,
            [
                vec!["1997", "$10.00", "$1.00"],
                vec!["1998", "$20.00", "$2.00"],
            ]
        );
        assert_eq!(slicer_caption(&result).as_deref(), Some("USA"));
    }

    #[test]
    fn rejects_more_than_two_axes_without_reading_cells() {
        let result = QueryResult {
            axes: vec![
                axis(AxisOrdinal::Columns, Vec::new()),
                axis(AxisOrdinal::Rows, Vec::new()),
                axis(AxisOrdinal::Pages, Vec::new()),
            ],
            slicer: None,
            cells: Vec::new(),
        };
        assert!(QueryTable::from_result(&result).is_err());
    }
}
