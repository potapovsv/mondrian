use crate::i18n::text;
use crate::metadata_panel::MetadataPanel;
use crate::query_panel::MdxPanel;
use crate::{NodePath, StructureNodeKind, WorkbenchConfig, WorkbenchLanguage, WorkbenchModel};
use eframe::egui;
use mondrian_schema::{XmlElement, XmlNode};
use std::path::{Path, PathBuf};

pub struct WorkbenchApp {
    model: WorkbenchModel,
    path_input: String,
    selected: Option<NodePath>,
    attribute_name: String,
    attribute_value: String,
    action_error: Option<String>,
    action_status: Option<String>,
    pending_open: Option<PathBuf>,
    database_url: String,
    show_mdx: bool,
    mdx_panel: MdxPanel,
    show_metadata: bool,
    metadata_panel: MetadataPanel,
    config: WorkbenchConfig,
    config_writable: bool,
    show_preferences: bool,
    preferences_recent_limit: usize,
    preferences_language: WorkbenchLanguage,
}

impl WorkbenchApp {
    pub fn new(model: WorkbenchModel) -> Self {
        match WorkbenchConfig::load_default() {
            Ok(config) => Self::with_config(model, config),
            Err(error) => {
                let config = WorkbenchConfig::default_path()
                    .map(WorkbenchConfig::new_at)
                    .unwrap_or_default();
                let mut app = Self::with_config(model, config);
                app.config_writable = false;
                app.action_error = Some(format!(
                    "Could not load Workbench preferences; using defaults without overwriting the file: {error}"
                ));
                app
            }
        }
    }

    pub fn with_config(model: WorkbenchModel, config: WorkbenchConfig) -> Self {
        crate::i18n::set_language(config.language());
        let path_input = model
            .path()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        let selected = model.document().map(|_| Vec::new());
        let config_writable = config.path().is_some();
        let preferences_recent_limit = config.recent_limit();
        let preferences_language = config.language();
        Self {
            model,
            path_input,
            selected,
            attribute_name: String::new(),
            attribute_value: String::new(),
            action_error: None,
            action_status: None,
            pending_open: None,
            database_url: String::new(),
            show_mdx: false,
            mdx_panel: MdxPanel::default(),
            show_metadata: false,
            metadata_panel: MetadataPanel::default(),
            config,
            config_writable,
            show_preferences: false,
            preferences_recent_limit,
            preferences_language,
        }
    }

    pub fn model(&self) -> &WorkbenchModel {
        &self.model
    }

    pub fn model_mut(&mut self) -> &mut WorkbenchModel {
        &mut self.model
    }

    pub fn config(&self) -> &WorkbenchConfig {
        &self.config
    }

    fn toolbar(&mut self, context: &egui::Context) {
        egui::TopBottomPanel::top("file_toolbar").show(context, |ui| {
            ui.horizontal(|ui| {
                ui.label("XML file");
                let path_response = ui.add(
                    egui::TextEdit::singleline(&mut self.path_input)
                        .desired_width(480.0)
                        .hint_text("Path to schema XML"),
                );
                let enter_pressed = path_response.lost_focus()
                    && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if ui.button(text("workbench.toolbar.open", "Open")).clicked() || enter_pressed {
                    let path = PathBuf::from(self.path_input.trim());
                    if path.as_os_str().is_empty() {
                        self.choose_open();
                    } else {
                        self.request_open(path);
                    }
                }
                if ui.button("Browse...").clicked() {
                    self.choose_open();
                }
                let recent_schemas = self.config.recent_schemas().to_vec();
                ui.menu_button("Open Recent", |ui| {
                    if recent_schemas.is_empty() {
                        ui.label("No recent schemas");
                    }
                    for path in &recent_schemas {
                        let label = path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .map(str::to_owned)
                            .unwrap_or_else(|| path.to_string_lossy().into_owned());
                        if ui
                            .button(label)
                            .on_hover_text(path.display().to_string())
                            .clicked()
                        {
                            self.request_open(path.clone());
                            ui.close_menu();
                        }
                    }
                    if !recent_schemas.is_empty() {
                        ui.separator();
                        if ui.button("Remove missing entries").clicked() {
                            self.config.remove_missing_recent();
                            self.persist_config();
                            ui.close_menu();
                        }
                    }
                });
                if ui.button(text("workbench.toolbar.save", "Save")).clicked() {
                    self.save();
                }
                if ui
                    .button(text("workbench.toolbar.saveAs", "Save As"))
                    .clicked()
                {
                    self.choose_save_as();
                }
                if ui.button("Validate").clicked() {
                    self.model.validate();
                    self.action_error = None;
                    self.action_status = None;
                    self.ensure_selection_exists();
                }
                if ui
                    .button(text("workbench.menu.newQuery", "MDX Query"))
                    .clicked()
                {
                    self.show_mdx = true;
                }
                if ui.button("Database Metadata").clicked() {
                    self.show_metadata = true;
                }
                if ui
                    .button(text("workbench.toolbar.preferences", "Preferences"))
                    .clicked()
                {
                    self.preferences_recent_limit = self.config.recent_limit();
                    self.preferences_language = self.config.language();
                    self.show_preferences = true;
                }
            });

            ui.horizontal_wrapped(|ui| {
                let dirty = if self.model.is_dirty() {
                    "* Unsaved changes"
                } else {
                    "Saved"
                };
                ui.label(egui::RichText::new(dirty).strong());
                ui.separator();
                let status = self.model.validation();
                let color = if status.is_valid() {
                    egui::Color32::from_rgb(35, 125, 65)
                } else if matches!(status, crate::ValidationStatus::Empty) {
                    ui.visuals().text_color()
                } else {
                    ui.visuals().error_fg_color
                };
                ui.colored_label(color, status.message());
            });

            if let Some(error) = &self.action_error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if let Some(status) = &self.action_status {
                ui.label(status);
            }
        });
    }

    fn schema_tree(&mut self, context: &egui::Context) {
        let model = &self.model;
        let selected = &mut self.selected;
        egui::SidePanel::left("schema_tree")
            .resizable(true)
            .default_width(280.0)
            .show(context, |ui| {
                ui.heading(text("common.schema.title", "Schema"));
                ui.separator();
                egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
                    if let Some(document) = model.document() {
                        show_element(ui, &document.root, &mut Vec::new(), selected);
                    } else {
                        ui.label("A well-formed XML document is required to show the tree.");
                    }
                });
            });
    }

    fn property_editor(&mut self, context: &egui::Context) {
        egui::CentralPanel::default().show(context, |ui| {
            let Some(path) = self.selected.clone() else {
                ui.heading(text("schemaExplorer.propertyTable.attribute", "Attribute"));
                ui.label("Select a schema element to edit its XML attributes.");
                return;
            };
            let Some(element) = self.model.element(&path).cloned() else {
                self.selected = None;
                return;
            };

            ui.heading(element_label(&element));
            ui.label(format!("XML element: <{}>", element.name));
            ui.add_space(8.0);

            let mut added_kind = None;
            let mut delete_requested = false;
            ui.horizontal_wrapped(|ui| {
                match element.name.as_str() {
                    "Schema" => {
                        if ui
                            .button(text("schemaExplorer.addCube.title", "Add Cube"))
                            .clicked()
                        {
                            added_kind = Some(StructureNodeKind::Cube);
                        }
                        if ui
                            .button(text("schemaExplorer.addDimension.title", "Add Dimension"))
                            .clicked()
                        {
                            added_kind = Some(StructureNodeKind::Dimension);
                        }
                    }
                    "Cube" => {
                        if ui
                            .button(text("schemaExplorer.addDimension.title", "Add Dimension"))
                            .clicked()
                        {
                            added_kind = Some(StructureNodeKind::Dimension);
                        }
                        if ui
                            .button(text("schemaExplorer.addMeasure.title", "Add Measure"))
                            .clicked()
                        {
                            added_kind = Some(StructureNodeKind::Measure);
                        }
                    }
                    "Dimension" => {
                        if ui
                            .button(text("schemaExplorer.addHierarchy.title", "Add Hierarchy"))
                            .clicked()
                        {
                            added_kind = Some(StructureNodeKind::Hierarchy);
                        }
                    }
                    "Hierarchy"
                        if ui
                            .button(text("schemaExplorer.addLevel.title", "Add Level"))
                            .clicked() =>
                    {
                        added_kind = Some(StructureNodeKind::Level);
                    }
                    _ => {}
                }
                if StructureNodeKind::from_element_name(&element.name).is_some()
                    && ui
                        .button(text("schemaExplorer.actionDelete.title", "Delete"))
                        .clicked()
                {
                    delete_requested = true;
                }
            });

            if let Some(kind) = added_kind {
                let result = match kind {
                    StructureNodeKind::Cube => self.model.add_cube(&path),
                    StructureNodeKind::Dimension => self.model.add_dimension(&path),
                    StructureNodeKind::Hierarchy => self.model.add_hierarchy(&path),
                    StructureNodeKind::Level => self.model.add_level(&path),
                    StructureNodeKind::Measure => self.model.add_measure(&path),
                };
                match result {
                    Ok(inserted) => {
                        self.selected = Some(inserted);
                        self.action_error = None;
                    }
                    Err(error) => self.action_error = Some(error.to_string()),
                }
                return;
            }
            if delete_requested {
                match self.model.delete_node(&path) {
                    Ok(_) => {
                        self.selected = Some(path[..path.len() - 1].to_vec());
                        self.action_error = None;
                    }
                    Err(error) => self.action_error = Some(error.to_string()),
                }
                return;
            }

            let mut edited_attribute = None;
            let mut removed_attribute = None;
            egui::Grid::new("attribute_grid")
                .num_columns(3)
                .spacing([12.0, 6.0])
                .striped(true)
                .show(ui, |ui| {
                    ui.strong(text("schemaExplorer.propertyTable.attribute", "Attribute"));
                    ui.strong(text("schemaExplorer.propertyTable.value", "Value"));
                    ui.label("");
                    ui.end_row();

                    for (name, value) in &element.attributes {
                        ui.label(name);
                        let mut edited_value = value.clone();
                        if ui
                            .add(egui::TextEdit::singleline(&mut edited_value).desired_width(320.0))
                            .changed()
                        {
                            edited_attribute = Some((name.clone(), edited_value));
                        }
                        if ui
                            .small_button(text("workbench.menu.delete", "Delete"))
                            .clicked()
                        {
                            removed_attribute = Some(name.clone());
                        }
                        ui.end_row();
                    }
                });

            if let Some((name, value)) = edited_attribute {
                let result = self.model.set_attribute(&path, &name, &value);
                self.handle_edit_result(result);
            }
            if let Some(name) = removed_attribute {
                let result = self.model.remove_attribute(&path, &name);
                self.handle_edit_result(result);
            }

            ui.add_space(12.0);
            ui.separator();
            ui.label("Set a new or existing XML attribute");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.attribute_name)
                        .hint_text("name")
                        .desired_width(140.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.attribute_value)
                        .hint_text("value")
                        .desired_width(280.0),
                );
                if ui.button("Set attribute").clicked() {
                    match self.model.set_attribute(
                        &path,
                        self.attribute_name.trim(),
                        &self.attribute_value,
                    ) {
                        Ok(_) => {
                            self.attribute_name.clear();
                            self.attribute_value.clear();
                            self.action_error = None;
                        }
                        Err(error) => self.action_error = Some(error.to_string()),
                    }
                }
            });
        });
    }

    fn xml_editor(&mut self, context: &egui::Context) {
        egui::TopBottomPanel::bottom("xml_editor")
            .resizable(true)
            .default_height(280.0)
            .min_height(100.0)
            .show(context, |ui| {
                ui.heading(text("workbench.menu.viewXML", "View XML"));
                ui.label("Raw XML edits update the tree whenever the document is well-formed.");
                let mut xml = self.model.xml().to_owned();
                let response = ui.add_sized(
                    ui.available_size(),
                    egui::TextEdit::multiline(&mut xml)
                        .font(egui::TextStyle::Monospace)
                        .lock_focus(true)
                        .desired_width(f32::INFINITY),
                );
                if response.changed() {
                    self.model.set_xml(xml);
                    self.action_error = None;
                    self.action_status = None;
                    self.ensure_selection_exists();
                }
            });
    }

    fn confirm_open(&mut self, context: &egui::Context) {
        if self.pending_open.is_none() {
            return;
        }
        let mut discard_and_open = false;
        let mut cancel = false;
        egui::Window::new(text("workbench.saveSchemaOnClose.title", "Save Schema"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(context, |ui| {
                ui.label("The current schema has unsaved changes.");
                ui.label("Opening another file will discard those changes.");
                ui.horizontal(|ui| {
                    if ui.button("Discard and open").clicked() {
                        discard_and_open = true;
                    }
                    if ui
                        .button(text("preferences.cancelButton.title", "Cancel"))
                        .clicked()
                    {
                        cancel = true;
                    }
                });
            });
        if discard_and_open {
            if let Some(path) = self.pending_open.take() {
                self.open_path(path);
            }
        } else if cancel {
            self.pending_open = None;
        }
    }

    fn preferences_window(&mut self, context: &egui::Context) {
        if !self.show_preferences {
            return;
        }
        let mut open = self.show_preferences;
        let mut accept = false;
        let mut cancel = false;
        egui::Window::new(text("preferences.pane.title", "Preferences"))
            .id(egui::Id::new("workbench_preferences_window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(context, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Recent schemas limit");
                    ui.add(
                        egui::DragValue::new(&mut self.preferences_recent_limit)
                            .range(1..=crate::MAX_RECENT_LIMIT),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("Language");
                    egui::ComboBox::from_id_salt("workbench_language")
                        .selected_text(self.preferences_language.display_name())
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.preferences_language,
                                WorkbenchLanguage::English,
                                WorkbenchLanguage::English.display_name(),
                            );
                            ui.selectable_value(
                                &mut self.preferences_language,
                                WorkbenchLanguage::Japanese,
                                WorkbenchLanguage::Japanese.display_name(),
                            );
                        });
                });
                ui.label("Database URLs and passwords are not stored in preferences.");
                ui.horizontal(|ui| {
                    if ui
                        .button(text("preferences.acceptButton.title", "Accept"))
                        .clicked()
                    {
                        accept = true;
                    }
                    if ui
                        .button(text("preferences.cancelButton.title", "Cancel"))
                        .clicked()
                    {
                        cancel = true;
                    }
                });
            });
        if accept {
            self.config.set_recent_limit(self.preferences_recent_limit);
            self.config.set_language(self.preferences_language);
            match self.config.save_atomic() {
                Ok(()) => {
                    self.config_writable = true;
                    crate::i18n::set_language(self.preferences_language);
                    context.send_viewport_cmd(egui::ViewportCommand::Title(text(
                        "workbench.panel.title",
                        "Schema Workbench",
                    )));
                    self.action_error = None;
                    self.action_status = Some("Preferences saved".into());
                    open = false;
                }
                Err(error) => self.action_error = Some(error.to_string()),
            }
        }
        self.show_preferences = open && !cancel;
    }

    fn mdx_window(&mut self, context: &egui::Context) {
        if !self.show_mdx {
            return;
        }
        let mut open = self.show_mdx;
        let panel = &mut self.mdx_panel;
        let model = &self.model;
        let database_url = &mut self.database_url;
        egui::Window::new(text("workbench.menu.newQuery", "MDX Query"))
            .id(egui::Id::new("mdx_query_window"))
            .open(&mut open)
            .default_size([900.0, 700.0])
            .min_size([500.0, 350.0])
            .show(context, |ui| panel.show(ui, model, database_url));
        self.show_mdx = open;
        if !open {
            self.mdx_panel.cancel();
        }
    }

    fn metadata_window(&mut self, context: &egui::Context) {
        if !self.show_metadata {
            return;
        }
        let mut open = self.show_metadata;
        let panel = &mut self.metadata_panel;
        let database_url = &mut self.database_url;
        egui::Window::new("Database Metadata")
            .id(egui::Id::new("database_metadata_window"))
            .open(&mut open)
            .default_size([650.0, 550.0])
            .min_size([400.0, 250.0])
            .show(context, |ui| panel.show(ui, database_url));
        self.show_metadata = open;
        if !open {
            self.metadata_panel.cancel();
        }
    }

    fn choose_open(&mut self) {
        let mut dialog = rfd::FileDialog::new().add_filter(
            text(
                "workbench.open.schema.file.type",
                "Mondrian Schema files (*.xml)",
            ),
            &["xml"],
        );
        if let Some(directory) = self.current_directory() {
            dialog = dialog.set_directory(directory);
        }
        if let Some(path) = dialog.pick_file() {
            self.request_open(path);
        }
    }

    fn choose_save_as(&mut self) {
        let mut dialog = rfd::FileDialog::new().add_filter("Mondrian Schema", &["xml"]);
        if let Some(directory) = self.current_directory() {
            dialog = dialog.set_directory(directory);
        }
        if let Some(path) = self.model.path() {
            if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                dialog = dialog.set_file_name(name);
            }
        }
        if let Some(path) = dialog.save_file() {
            match self.model.save_as(&path) {
                Ok(()) => self.saved(&path),
                Err(error) => self.action_error = Some(error.to_string()),
            }
        }
    }

    fn current_directory(&self) -> Option<PathBuf> {
        let input = PathBuf::from(self.path_input.trim());
        if input.is_dir() {
            return Some(input);
        }
        self.model
            .path()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| {
                input
                    .parent()
                    .filter(|path| path.is_dir())
                    .map(Path::to_path_buf)
            })
    }

    fn request_open(&mut self, path: PathBuf) {
        if self.model.is_dirty() {
            self.pending_open = Some(path);
        } else {
            self.open_path(path);
        }
    }

    fn open_path(&mut self, path: PathBuf) {
        match self.model.open(&path) {
            Ok(()) => {
                self.mdx_panel.cancel();
                self.path_input = path.display().to_string();
                self.selected = self.model.document().map(|_| Vec::new());
                self.action_error = None;
                self.action_status = Some(format!("Opened {}", path.display()));
                self.record_recent(&path);
            }
            Err(error) => self.action_error = Some(error.to_string()),
        }
    }

    fn save(&mut self) {
        match self.model.save() {
            Ok(()) => {
                if let Some(path) = self.model.path().map(Path::to_path_buf) {
                    self.saved(&path);
                }
            }
            Err(error) => self.action_error = Some(error.to_string()),
        }
    }

    fn saved(&mut self, path: &Path) {
        self.path_input = path.display().to_string();
        self.action_error = None;
        self.action_status = Some(format!("Saved {}", path.display()));
        self.record_recent(path);
    }

    fn record_recent(&mut self, path: &Path) {
        self.config.record_recent(path.to_path_buf());
        self.persist_config();
    }

    fn persist_config(&mut self) {
        if !self.config_writable {
            return;
        }
        if let Err(error) = self.config.save_atomic() {
            self.action_error = Some(format!("Could not save Workbench preferences: {error}"));
        }
    }

    fn ensure_selection_exists(&mut self) {
        if self
            .selected
            .as_deref()
            .is_some_and(|path| self.model.element(path).is_none())
        {
            self.selected = self.model.document().map(|_| Vec::new());
        }
    }

    fn handle_edit_result(&mut self, result: Result<bool, crate::WorkbenchError>) {
        match result {
            Ok(_) => self.action_error = None,
            Err(error) => self.action_error = Some(error.to_string()),
        }
    }
}

impl Default for WorkbenchApp {
    fn default() -> Self {
        Self::new(WorkbenchModel::default())
    }
}

impl eframe::App for WorkbenchApp {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        context.send_viewport_cmd(egui::ViewportCommand::Title(text(
            "workbench.panel.title",
            "Schema Workbench",
        )));
        self.mdx_panel.poll();
        self.metadata_panel.poll();
        self.toolbar(context);
        self.xml_editor(context);
        self.schema_tree(context);
        self.property_editor(context);
        self.confirm_open(context);
        self.preferences_window(context);
        self.mdx_window(context);
        self.metadata_window(context);
        if !self.show_mdx {
            self.mdx_panel.cancel();
        }
        if !self.show_metadata {
            self.metadata_panel.cancel();
        }
    }
}

fn show_element(
    ui: &mut egui::Ui,
    element: &XmlElement,
    path: &mut NodePath,
    selected: &mut Option<NodePath>,
) {
    let children: Vec<(usize, &XmlElement)> = element
        .children
        .iter()
        .enumerate()
        .filter_map(|(index, node)| match node {
            XmlNode::Element(child) if is_tree_element(child) => Some((index, child)),
            _ => None,
        })
        .collect();

    let mut label = egui::RichText::new(element_label(element));
    if selected.as_deref() == Some(path.as_slice()) {
        label = label.strong();
    }
    if children.is_empty() {
        if ui
            .selectable_label(selected.as_deref() == Some(path.as_slice()), label)
            .clicked()
        {
            *selected = Some(path.clone());
        }
        return;
    }

    let response = egui::CollapsingHeader::new(label)
        .id_salt(("schema_element", &path))
        .default_open(path.is_empty())
        .show(ui, |ui| {
            for (index, child) in children {
                path.push(index);
                show_element(ui, child, path, selected);
                path.pop();
            }
        });
    if response.header_response.clicked() {
        *selected = Some(path.clone());
    }
}

fn is_tree_element(element: &XmlElement) -> bool {
    matches!(
        element.name.as_str(),
        "Schema" | "Cube" | "Dimension" | "DimensionUsage" | "Hierarchy" | "Level" | "Measure"
    )
}

fn element_label(element: &XmlElement) -> String {
    let name = element
        .attr("name")
        .filter(|name| !name.is_empty())
        .or_else(|| {
            element
                .attr("caption")
                .filter(|caption| !caption.is_empty())
        });
    match name {
        Some(name) => format!("{} - {name}", element.name),
        None => element.name.clone(),
    }
}
