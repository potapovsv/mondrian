use crate::i18n::text;
use crate::{
    DatabaseTable, MetadataController, MetadataRequest, MetadataStatus, load_database_metadata,
};
use eframe::egui;
use std::sync::mpsc::{Receiver, Sender};
use tokio::runtime::Runtime;

struct MetadataCompletion {
    id: u64,
    outcome: Result<Vec<DatabaseTable>, String>,
}

pub struct MetadataPanel {
    metadata: MetadataController,
    runtime: Runtime,
    sender: Sender<MetadataCompletion>,
    receiver: Receiver<MetadataCompletion>,
}

impl MetadataPanel {
    pub fn show(&mut self, ui: &mut egui::Ui, database_url: &mut String) {
        ui.horizontal(|ui| {
            ui.label("Database URL");
            ui.add(
                egui::TextEdit::singleline(database_url)
                    .desired_width(520.0)
                    .hint_text("postgres://user:password@host/database"),
            );
        });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !database_url.trim().is_empty(),
                    egui::Button::new(text("queryPanel.connect.title", "Connect")),
                )
                .clicked()
            {
                self.connect(database_url, ui.ctx());
            }
            if ui
                .add_enabled(
                    self.metadata.is_loading(),
                    egui::Button::new(text("preferences.cancelButton.title", "Cancel")),
                )
                .clicked()
            {
                self.metadata.cancel();
            }
        });

        match self.metadata.status() {
            MetadataStatus::Idle => {}
            MetadataStatus::Loading => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Loading database metadata...");
                });
            }
            MetadataStatus::Ready => {
                ui.label(format!("Loaded {} table(s)", self.metadata.tables().len()));
            }
            MetadataStatus::Failed => {
                if let Some(error) = self.metadata.error() {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
            }
            MetadataStatus::Cancelled => {
                ui.label("Metadata request cancelled");
            }
        }

        if self.metadata.status() == MetadataStatus::Ready && self.metadata.tables().is_empty() {
            ui.label("No user tables or columns were returned for this database URL.");
        }
        egui::ScrollArea::vertical()
            .id_salt("metadata_tree_scroll")
            .auto_shrink(false)
            .show(ui, |ui| {
                for table in self.metadata.tables() {
                    show_table(ui, table);
                }
            });
    }

    pub fn poll(&mut self) {
        while let Ok(completion) = self.receiver.try_recv() {
            self.metadata.complete(completion.id, completion.outcome);
        }
    }

    pub fn cancel(&mut self) {
        self.metadata.cancel();
    }

    fn connect(&mut self, database_url: &str, context: &egui::Context) {
        let MetadataRequest { id, cancellation } = self.metadata.start();
        let database_url = database_url.trim().to_owned();
        let sender = self.sender.clone();
        let context = context.clone();
        self.runtime.spawn(async move {
            let outcome = load_database_metadata(&database_url, cancellation).await;
            let _ = sender.send(MetadataCompletion { id, outcome });
            context.request_repaint();
        });
    }
}

impl Default for MetadataPanel {
    fn default() -> Self {
        let (sender, receiver) = std::sync::mpsc::channel();
        Self {
            metadata: MetadataController::default(),
            runtime: Runtime::new().expect("Tokio runtime is required for metadata loading"),
            sender,
            receiver,
        }
    }
}

impl Drop for MetadataPanel {
    fn drop(&mut self) {
        self.metadata.cancel();
    }
}

fn show_table(ui: &mut egui::Ui, table: &DatabaseTable) {
    let title = table.schema.as_ref().map_or_else(
        || table.name.clone(),
        |schema| format!("{schema}.{}", table.name),
    );
    egui::CollapsingHeader::new(title)
        .id_salt(("metadata_table", &table.schema, &table.name))
        .show(ui, |ui| {
            for column in &table.columns {
                let nullability = if column.nullable { "NULL" } else { "NOT NULL" };
                ui.label(format!(
                    "{}: {} ({nullability})",
                    column.name, column.data_type
                ));
            }
        });
}
