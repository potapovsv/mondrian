use crate::i18n::text;
use crate::{
    QueryController, QueryStatus, QueryTable, WorkbenchModel, execute_mdx, slicer_caption,
};
use eframe::egui;
use mondrian::{ConnectionConfig, QueryResult};
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender};
use tokio::runtime::Runtime;

struct QueryCompletion {
    id: u64,
    outcome: Result<QueryResult, String>,
}

pub struct MdxPanel {
    mdx: String,
    query: QueryController,
    runtime: Runtime,
    sender: Sender<QueryCompletion>,
    receiver: Receiver<QueryCompletion>,
}

impl MdxPanel {
    pub fn show(&mut self, ui: &mut egui::Ui, model: &WorkbenchModel, database_url: &mut String) {
        ui.horizontal(|ui| {
            ui.label("Database URL");
            ui.add(
                egui::TextEdit::singleline(database_url)
                    .desired_width(520.0)
                    .hint_text("mysql://user:password@host/database"),
            );
        });
        ui.horizontal(|ui| {
            ui.label("Catalog");
            match model.path() {
                Some(path) => ui.label(path.display().to_string()),
                None => ui.label("No schema file selected"),
            };
        });
        if model.is_dirty() {
            ui.label("Save the schema before executing MDX so the catalog matches the editor.");
        } else if !model.validation().is_valid() {
            ui.label("A valid schema is required before executing MDX.");
        }

        ui.label("MDX");
        ui.add_sized(
            [ui.available_width(), 130.0],
            egui::TextEdit::multiline(&mut self.mdx)
                .font(egui::TextStyle::Monospace)
                .lock_focus(true)
                .hint_text("SELECT ... ON COLUMNS FROM [Cube]"),
        );
        ui.horizontal(|ui| {
            let can_execute = model.path().is_some()
                && model.validation().is_valid()
                && !model.is_dirty()
                && !database_url.trim().is_empty()
                && !self.mdx.trim().is_empty();
            if ui
                .add_enabled(
                    can_execute,
                    egui::Button::new(text("queryPanel.execute.title", "Execute")),
                )
                .clicked()
            {
                if let Some(catalog) = model.path() {
                    self.execute(catalog, database_url, ui.ctx());
                }
            }
            if ui
                .add_enabled(
                    self.query.is_running(),
                    egui::Button::new(text("preferences.cancelButton.title", "Cancel")),
                )
                .clicked()
            {
                self.query.cancel();
            }
        });

        self.show_status(ui);
        self.show_result(ui);
    }

    pub fn poll(&mut self) {
        while let Ok(completion) = self.receiver.try_recv() {
            self.query.complete(completion.id, completion.outcome);
        }
    }

    pub fn cancel(&mut self) {
        self.query.cancel();
    }

    fn execute(&mut self, catalog: &Path, database_url: &str, context: &egui::Context) {
        let request = self.query.start();
        let config = ConnectionConfig::new(database_url.trim().to_owned(), catalog.to_path_buf());
        let mdx = self.mdx.clone();
        let sender = self.sender.clone();
        let context = context.clone();
        self.runtime.spawn(async move {
            let outcome = execute_mdx(config, mdx, request.cancellation).await;
            let _ = sender.send(QueryCompletion {
                id: request.id,
                outcome,
            });
            context.request_repaint();
        });
    }

    fn show_status(&self, ui: &mut egui::Ui) {
        match self.query.status() {
            QueryStatus::Idle => {}
            QueryStatus::Running => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Executing MDX...");
                });
            }
            QueryStatus::Succeeded => {
                let cells = self.query.result().map_or(0, |result| result.cells.len());
                ui.colored_label(
                    egui::Color32::from_rgb(35, 125, 65),
                    format!("Query completed: {cells} cell(s)"),
                );
            }
            QueryStatus::Failed => {
                if let Some(error) = self.query.error() {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
            }
            QueryStatus::Cancelled => {
                ui.label("Query cancelled");
            }
        }
    }

    fn show_result(&self, ui: &mut egui::Ui) {
        let Some(result) = self.query.result() else {
            return;
        };
        if let Some(caption) = slicer_caption(result) {
            ui.label(format!("Slicer: {caption}"));
        }
        let Some(table) = self.query.table() else {
            return;
        };
        show_table(ui, table);
    }
}

impl Default for MdxPanel {
    fn default() -> Self {
        let (sender, receiver) = std::sync::mpsc::channel();
        Self {
            mdx: String::new(),
            query: QueryController::default(),
            runtime: Runtime::new().expect("Tokio runtime is required for MDX execution"),
            sender,
            receiver,
        }
    }
}

impl Drop for MdxPanel {
    fn drop(&mut self) {
        self.query.cancel();
    }
}

fn show_table(ui: &mut egui::Ui, table: &QueryTable) {
    egui::ScrollArea::both()
        .id_salt("mdx_result_scroll")
        .auto_shrink(false)
        .show(ui, |ui| {
            egui::Grid::new("mdx_result_grid")
                .striped(true)
                .show(ui, |ui| {
                    for column in &table.columns {
                        ui.strong(column);
                    }
                    ui.end_row();
                    for row in &table.rows {
                        for value in row {
                            ui.label(value);
                        }
                        ui.end_row();
                    }
                });
        });
}
