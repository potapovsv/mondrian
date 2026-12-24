use eframe::egui;
use mondrian_workbench::WorkbenchApp;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1200.0, 800.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Mondrian Schema Workbench",
        options,
        Box::new(|_context| Ok(Box::<WorkbenchApp>::default())),
    )
}
